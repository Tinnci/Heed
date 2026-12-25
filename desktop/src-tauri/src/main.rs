#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{Manager, State};
use tauri_plugin_shell::{
    ShellExt,
    process::{CommandChild, CommandEvent},
};
use tokio::sync::{Mutex, mpsc};

mod credential_store;
mod desktop_windows;
mod event_export;
mod profile_directory;
mod protocol_contract;
mod rpc_reply;
mod updater;

#[cfg(all(test, target_os = "windows"))]
mod windows_credentials_test;

#[cfg(all(test, any(target_os = "linux", target_os = "windows")))]
const IMAP_CREDENTIAL_SERVICE: &str = "dev.heed.mail.imap";

#[derive(Deserialize)]
struct AccountLocation {
    account_id: String,
    mailbox: String,
}

#[derive(Deserialize)]
struct AccountSetup {
    account_id: String,
    host: String,
    port: u16,
    username: String,
    mailbox: String,
    transport: String,
    password: String,
}

#[derive(Serialize)]
struct SavedImapConfig<'a> {
    account_id: &'a str,
    host: &'a str,
    port: u16,
    username: &'a str,
    mailbox: &'a str,
    transport: &'a str,
}

#[derive(Clone, Serialize)]
struct ProfileInfo {
    account_id: Option<String>,
    mailbox: Option<String>,
    online: bool,
    setup_blocked: bool,
    credential_error: Option<String>,
}

struct AccountConfig {
    path: PathBuf,
    external: bool,
    account: Option<AccountLocation>,
}

#[derive(Deserialize)]
struct ExternalAccountConfig {
    #[serde(flatten)]
    location: AccountLocation,
    host: String,
    port: u16,
    username: String,
    transport: String,
}

fn read_account_config(
    profile: &std::path::Path,
    override_path: Option<std::ffi::OsString>,
) -> AccountConfig {
    let external = override_path.is_some();
    let path = override_path
        .map(PathBuf::from)
        .unwrap_or_else(|| profile.join("imap.json"));
    let account = std::fs::read(&path)
        .ok()
        .and_then(|bytes| {
            if external {
                let config: ExternalAccountConfig = serde_json::from_slice(&bytes).ok()?;
                validate_imap_fields(
                    &config.location.account_id,
                    &config.host,
                    config.port,
                    &config.username,
                    &config.location.mailbox,
                    &config.transport,
                )
                .ok()?;
                Some(config.location)
            } else {
                serde_json::from_slice::<AccountLocation>(&bytes).ok()
            }
        })
        .filter(|a| !a.account_id.is_empty() && !a.mailbox.is_empty());
    AccountConfig {
        path,
        external,
        account,
    }
}

enum CoreChild {
    Sidecar(CommandChild),
    #[cfg(unix)]
    Native(std::process::Child),
}

impl CoreChild {
    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        match self {
            Self::Sidecar(child) => child.write(bytes).map_err(|error| error.to_string()),
            #[cfg(unix)]
            Self::Native(child) => {
                use std::io::Write;
                child
                    .stdin
                    .as_mut()
                    .ok_or_else(|| "core stdin is unavailable".to_owned())?
                    .write_all(bytes)
                    .map_err(|error| error.to_string())
            }
        }
    }

    fn kill(self) {
        match self {
            Self::Sidecar(child) => {
                let _ = child.kill();
            }
            #[cfg(unix)]
            Self::Native(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[cfg(unix)]
fn unix_target_triple() -> Option<&'static str> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some("x86_64-unknown-linux-gnu")
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some("aarch64-unknown-linux-gnu")
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Some("x86_64-apple-darwin")
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Some("aarch64-apple-darwin")
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
    )))]
    {
        None
    }
}

#[cfg(unix)]
fn resolve_unix_core_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("HEED_CORE_BIN") {
        let candidate = PathBuf::from(path);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let dir = exe
        .parent()
        .ok_or_else(|| "desktop executable has no parent directory".to_owned())?;
    let plain = dir.join("heed-core");
    if plain.is_file() {
        return Ok(plain);
    }
    if let Some(triple) = unix_target_triple() {
        let suffixed = dir.join(format!("heed-core-{triple}"));
        if suffixed.is_file() {
            return Ok(suffixed);
        }
    }
    Err("heed-core sidecar binary not found next to desktop executable".into())
}

#[cfg(unix)]
fn read_optional_smtp_password(
    profile_dir: &std::path::Path,
    account_id: &str,
) -> Option<credential_store::SecretString> {
    if let Ok(value) = std::env::var("HEED_SMTP_PASSWORD")
        && !value.is_empty()
    {
        return Some(credential_store::SecretString::new(value));
    }
    let key = credential_store::scoped_key(
        profile_dir,
        account_id,
        credential_store::CredentialProtocol::Smtp,
    );
    let raw = keyring::Entry::new(credential_store::CREDENTIAL_SERVICE, &key)
        .ok()?
        .get_password()
        .ok()?;
    credential_store::CredentialEnvelope::parse_or_legacy(&raw)
        .ok()?
        .into_password_secret()
}

#[cfg(unix)]
fn spawn_unix_core_with_password_fd(
    mut args: Vec<String>,
    control_address: &str,
    token: &str,
    password: &credential_store::SecretString,
    smtp_password: Option<&credential_store::SecretString>,
    sender: mpsc::Sender<Result<Value, String>>,
) -> Result<CoreChild, String> {
    use std::io::{Read, Write};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    const F_SETFD: std::ffi::c_int = 2;
    const STDERR_TAIL_LIMIT: usize = 1024;
    unsafe extern "C" {
        fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int;
    }

    let core_path = resolve_unix_core_path()?;
    let (reader, mut writer) = std::io::pipe().map_err(|error| error.to_string())?;
    let read_fd = reader.as_raw_fd();
    args.push("--password-fd".to_owned());
    args.push(read_fd.to_string());

    let smtp_pipe = if smtp_password.is_some() {
        let (smtp_reader, smtp_writer) = std::io::pipe().map_err(|error| error.to_string())?;
        let smtp_fd = smtp_reader.as_raw_fd();
        args.push("--smtp-password-fd".to_owned());
        args.push(smtp_fd.to_string());
        Some((smtp_reader, smtp_writer, smtp_fd))
    } else {
        None
    };
    let smtp_read_fd = smtp_pipe.as_ref().map(|(_, _, fd)| *fd);

    let mut command = Command::new(core_path);
    command
        .args(&args)
        .env("HEED_CONTROL_ADDRESS", control_address)
        .env("HEED_CONTROL_TOKEN", token)
        .env_remove("HEED_IMAP_PASSWORD")
        .env_remove("HEED_SMTP_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Clear FD_CLOEXEC only in the forked child before exec so the core process
    // receives anonymous password pipes without exporting secrets in environ.
    unsafe {
        command.pre_exec(move || {
            if fcntl(read_fd, F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(fd) = smtp_read_fd
                && fcntl(fd, F_SETFD, 0) == -1
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    drop(reader);
    if let Err(error) = writer
        .write_all(password.expose().as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error.to_string());
    }
    drop(writer);
    if let Some((smtp_reader, mut smtp_writer, _)) = smtp_pipe {
        drop(smtp_reader);
        if let Some(secret) = smtp_password
            && let Err(error) = smtp_writer
                .write_all(secret.expose().as_bytes())
                .and_then(|()| smtp_writer.write_all(b"\n"))
                .and_then(|()| smtp_writer.flush())
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.to_string());
        }
        drop(smtp_writer);
    }
    let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let tail = std::sync::Arc::clone(&stderr_tail);
        tauri::async_runtime::spawn_blocking(move || {
            let mut buf = [0u8; 512];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if let Ok(mut guard) = tail.lock() {
                            guard.extend_from_slice(&buf[..n]);
                            if guard.len() > STDERR_TAIL_LIMIT {
                                let drop_n = guard.len() - STDERR_TAIL_LIMIT;
                                guard.drain(..drop_n);
                            }
                        }
                    }
                }
            }
        });
    }
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "core stdout is unavailable".to_owned())?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut reader = FrameReader::new();
        let mut buf = [0u8; 8192];
        let exit_message = |base: &str| {
            let context = stderr_tail
                .lock()
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
                .filter(|s| !s.is_empty());
            match context {
                Some(detail) => format!("{base}: {detail}"),
                None => base.to_owned(),
            }
        };
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => {
                    let _ = sender.blocking_send(Err(exit_message("core process exited")));
                    return;
                }
                Ok(n) => match reader.push(&buf[..n]) {
                    Ok(frames) => {
                        for frame in frames {
                            if sender.blocking_send(Ok(frame)).is_err() {
                                return;
                            }
                        }
                    }
                    Err(error) => {
                        let _ = sender.blocking_send(Err(error));
                        return;
                    }
                },
                Err(_) => {
                    let _ = sender.blocking_send(Err(exit_message("core process failed")));
                    return;
                }
            }
        }
    });
    Ok(CoreChild::Native(child))
}

struct CoreIo {
    child: Option<CoreChild>,
    replies: mpsc::Receiver<Result<Value, String>>,
}

impl CoreIo {
    fn invalidate(&mut self) {
        if let Some(child) = self.child.take() {
            child.kill();
        }
    }
}

struct CoreBridge {
    io: Mutex<CoreIo>,
    control: std::sync::Arc<std::sync::Mutex<Option<std::net::TcpStream>>>,
    next_id: AtomicU64,
    profile: ProfileInfo,
    profile_dir: PathBuf,
    external_config: bool,
}

struct FrameReader {
    bytes: Vec<u8>,
}

impl FrameReader {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<Vec<Value>, String> {
        self.bytes.extend_from_slice(chunk);
        let mut frames = Vec::new();
        loop {
            if self.bytes.len() < 4 {
                break;
            }
            let size = u32::from_be_bytes(self.bytes[..4].try_into().unwrap()) as usize;
            if size == 0 || size > protocol_contract::contract().max_frame_bytes {
                return Err("core reply size is invalid".into());
            }
            if self.bytes.len() < 4 + size {
                break;
            }
            let frame = serde_json::from_slice(&self.bytes[4..4 + size])
                .map_err(|_| "core reply is invalid JSON")?;
            self.bytes.drain(..4 + size);
            frames.push(frame);
        }
        Ok(frames)
    }
}

impl CoreBridge {
    fn start(app: &tauri::App, selected_profile: Option<&std::path::Path>) -> Result<Self, String> {
        let profile_dir = match selected_profile {
            Some(path) => path.to_path_buf(),
            None => app
                .path()
                .app_data_dir()
                .map_err(|error| error.to_string())?,
        };
        std::fs::create_dir_all(&profile_dir).map_err(|error| error.to_string())?;
        let database = profile_dir.join("heed.db");
        let config = read_account_config(&profile_dir, std::env::var_os("HEED_IMAP_CONFIG"));
        let account = &config.account;
        let (password, credential_error) = match std::env::var("HEED_IMAP_PASSWORD") {
            Ok(value) => (Some(credential_store::SecretString::new(value)), None),
            Err(_) => match account.as_ref() {
                Some(value) => match credential_store::read_password_with_fallback(
                    &profile_dir,
                    &value.account_id,
                    credential_store::CredentialProtocol::Imap,
                ) {
                    Ok(secret) => (Some(secret), None),
                    Err(error) => (None, Some(error.code().to_owned())),
                },
                None => (None, None),
            },
        };
        let online = account.is_some() && password.is_some();
        if let Some(code) = &credential_error {
            eprintln!("heed-desktop: IMAP credential lookup failed: {code}");
        }
        let profile = ProfileInfo {
            account_id: account.as_ref().map(|value| value.account_id.clone()),
            mailbox: account.as_ref().map(|value| value.mailbox.clone()),
            online,
            setup_blocked: config.external && account.is_none(),
            credential_error,
        };
        let mut args = vec![
            if cfg!(unix) && std::env::var("HEED_SHARED_CORE").as_deref() == Ok("1") {
                "serve-shared".to_owned()
            } else {
                "serve".to_owned()
            },
            database
                .to_str()
                .ok_or("database path must contain valid Unicode")?
                .to_owned(),
        ];
        if online {
            args.push(
                config
                    .path
                    .to_str()
                    .ok_or("config path must contain valid Unicode")?
                    .to_owned(),
            );
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let control_address = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let token = uuid::Uuid::new_v4().simple().to_string();
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let (sender, replies) = mpsc::channel(8);
        #[cfg(unix)]
        let smtp_password = account
            .as_ref()
            .filter(|_| online)
            .and_then(|value| read_optional_smtp_password(&profile_dir, &value.account_id));
        #[cfg(unix)]
        let child = if let Some(password) = password.as_ref().filter(|_| online) {
            spawn_unix_core_with_password_fd(
                args,
                &control_address,
                &token,
                password,
                smtp_password.as_ref(),
                sender.clone(),
            )?
        } else {
            let (mut events, child) = app
                .shell()
                .sidecar("heed-core")
                .map_err(|error| error.to_string())?
                .args(args)
                .env("HEED_CONTROL_ADDRESS", control_address)
                .env("HEED_CONTROL_TOKEN", token.clone())
                .set_raw_out(true)
                .spawn()
                .map_err(|error| error.to_string())?;
            tauri::async_runtime::spawn(async move {
                let mut reader = FrameReader::new();
                while let Some(event) = events.recv().await {
                    match event {
                        CommandEvent::Stdout(chunk) => match reader.push(&chunk) {
                            Ok(frames) => {
                                for frame in frames {
                                    if sender.send(Ok(frame)).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            Err(error) => {
                                let _ = sender.send(Err(error)).await;
                                return;
                            }
                        },
                        CommandEvent::Terminated(_) => {
                            let _ = sender.send(Err("core process exited".into())).await;
                            return;
                        }
                        CommandEvent::Error(_) => {
                            let _ = sender.send(Err("core process failed".into())).await;
                            return;
                        }
                        CommandEvent::Stderr(_) => {}
                        _ => {}
                    }
                }
            });
            CoreChild::Sidecar(child)
        };
        #[cfg(not(unix))]
        let child = {
            let mut command = app
                .shell()
                .sidecar("heed-core")
                .map_err(|error| error.to_string())?
                .args(args)
                .env("HEED_CONTROL_ADDRESS", control_address)
                .env("HEED_CONTROL_TOKEN", token.clone())
                .set_raw_out(true);
            if let Some(password) = password.as_ref().filter(|_| online) {
                command = command.env("HEED_IMAP_PASSWORD", password.expose());
            }
            let (mut events, child) = command.spawn().map_err(|error| error.to_string())?;
            tauri::async_runtime::spawn(async move {
                let mut reader = FrameReader::new();
                while let Some(event) = events.recv().await {
                    match event {
                        CommandEvent::Stdout(chunk) => match reader.push(&chunk) {
                            Ok(frames) => {
                                for frame in frames {
                                    if sender.send(Ok(frame)).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            Err(error) => {
                                let _ = sender.send(Err(error)).await;
                                return;
                            }
                        },
                        CommandEvent::Terminated(_) => {
                            let _ = sender.send(Err("core process exited".into())).await;
                            return;
                        }
                        CommandEvent::Error(_) => {
                            let _ = sender.send(Err("core process failed".into())).await;
                            return;
                        }
                        CommandEvent::Stderr(_) => {}
                        _ => {}
                    }
                }
            });
            CoreChild::Sidecar(child)
        };
        let control = std::sync::Arc::new(std::sync::Mutex::new(None));
        let accepted = std::sync::Arc::clone(&control);
        // Do not delay app startup while the sidecar opens its profile.
        tauri::async_runtime::spawn_blocking(move || {
            use std::io::Read;
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut received = [0; 32];
                        if stream.read_exact(&mut received).is_ok() && received == token.as_bytes()
                        {
                            if let Ok(mut slot) = accepted.lock() {
                                *slot = Some(stream);
                            }
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            control,
            io: Mutex::new(CoreIo {
                child: Some(child),
                replies,
            }),
            next_id: AtomicU64::new(1),
            profile,
            profile_dir,
            external_config: config.external,
        })
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call_structured(method, params)
            .await
            .map_err(|error| error.message)
    }

    async fn call_structured(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, rpc_reply::ApplicationError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let bytes = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params
        }))
        .map_err(|error| error.to_string())?;
        if bytes.len() > protocol_contract::contract().max_frame_bytes {
            return Err(rpc_reply::ApplicationError {
                message: "core request is too large".into(),
                code: "INVALID_ARGUMENT".into(),
                retryable: false,
                suggested_action: "Reduce request size to the published frame budget.".into(),
            });
        }
        let size = u32::try_from(bytes.len()).map_err(|_| "core request is too large")?;
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend_from_slice(&size.to_be_bytes());
        frame.extend_from_slice(&bytes);
        if matches!(
            method,
            "cancel_remote_work"
                | "cancel_index_jobs"
                | "cancel_analysis_job"
                | "get_analysis_status"
                | "get_runtime_status"
                | "get_background_indexing"
                | "set_background_indexing"
        ) {
            let control = std::sync::Arc::clone(&self.control);
            return tauri::async_runtime::spawn_blocking(move || {
                use std::io::{Read, Write};
                let mut slot = control.lock().map_err(|_| {
                    rpc_reply::ApplicationError::from("control channel poisoned".to_owned())
                })?;
                let mut protocol_failed = true;
                let result = (|| -> Result<Value, rpc_reply::ApplicationError> {
                    let stream = slot.as_mut().ok_or("control channel is not ready")?;
                    stream.write_all(&frame).map_err(|e| e.to_string())?;
                    let mut header = [0; 4];
                    stream.read_exact(&mut header).map_err(|e| e.to_string())?;
                    let n = u32::from_be_bytes(header) as usize;
                    if n == 0 || n > protocol_contract::contract().max_frame_bytes {
                        return Err("invalid control frame".into());
                    }
                    let mut bytes = vec![0; n];
                    stream.read_exact(&mut bytes).map_err(|e| e.to_string())?;
                    let reply = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                    match rpc_reply::decode(reply, id) {
                        Ok(result) => {
                            protocol_failed = false;
                            Ok(result)
                        }
                        Err(rpc_reply::ReplyError::Application(e)) => {
                            protocol_failed = false;
                            Err(e)
                        }
                        Err(rpc_reply::ReplyError::Protocol(e)) => Err(e.into()),
                    }
                })();
                if protocol_failed {
                    slot.take();
                }
                result
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        let mut io = self.io.lock().await;
        let write = io
            .child
            .as_mut()
            .ok_or("core process is unavailable")?
            .write(&frame);
        if let Err(error) = write {
            io.invalidate();
            return Err(error.to_string().into());
        }
        let response_seconds = if matches!(method, "configure_analysis_model" | "run_analysis_jobs")
        {
            150
        } else {
            120
        };
        let received =
            match tokio::time::timeout(Duration::from_secs(response_seconds), io.replies.recv())
                .await
            {
                Ok(Some(reply)) => reply,
                Ok(None) => Err("core response stream closed".into()),
                Err(_) => Err("core request timed out".into()),
            };
        let reply = match received {
            Ok(reply) => reply,
            Err(error) => {
                io.invalidate();
                return Err(error.into());
            }
        };
        match rpc_reply::decode(reply, id) {
            Ok(result) => Ok(result),
            Err(rpc_reply::ReplyError::Application(message)) => Err(message),
            Err(rpc_reply::ReplyError::Protocol(message)) => {
                io.invalidate();
                Err(message.into())
            }
        }
    }
}

fn validate_setup(setup: &AccountSetup) -> Result<(), String> {
    if setup.password.is_empty() || setup.password.len() > 1024 {
        return Err("invalid password".into());
    }
    validate_imap_fields(
        &setup.account_id,
        &setup.host,
        setup.port,
        &setup.username,
        &setup.mailbox,
        &setup.transport,
    )
}

fn validate_imap_fields(
    account: &str,
    host: &str,
    port: u16,
    username: &str,
    mailbox: &str,
    transport: &str,
) -> Result<(), String> {
    for value in [account, host, username, mailbox] {
        if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
            return Err("invalid account field".into());
        }
    }
    if port == 0 {
        return Err("invalid port".into());
    }
    if !matches!(transport, "implicit_tls" | "start_tls" | "local_plaintext") {
        return Err("invalid IMAP transport".into());
    }
    if transport == "local_plaintext" && !matches!(host, "localhost" | "127.0.0.1" | "::1") {
        return Err("plaintext IMAP is limited to local test servers".into());
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "windows")))]
fn save_account(profile_dir: PathBuf, setup: AccountSetup) -> Result<(), String> {
    save_account_with(profile_dir, setup, false, store_password)
}

fn save_account_with(
    profile_dir: PathBuf,
    setup: AccountSetup,
    external: bool,
    save: impl FnOnce(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    if external {
        return Err("Account setup is disabled while HEED_IMAP_CONFIG is set; correct or remove that override and restart Heed".into());
    }
    validate_setup(&setup)?;
    let config_path = profile_dir.join("imap.json");
    if config_path.exists() {
        return Err("an account is already configured for this profile".into());
    }
    save(&setup.account_id, &setup.password)?;
    let config = SavedImapConfig {
        account_id: &setup.account_id,
        host: &setup.host,
        port: setup.port,
        username: &setup.username,
        mailbox: &setup.mailbox,
        transport: &setup.transport,
    };
    let bytes = serde_json::to_vec_pretty(&config).map_err(|error| error.to_string())?;
    let temp_path = profile_dir.join("imap.json.tmp");
    let mut temp_file = std::fs::File::create(&temp_path).map_err(|error| error.to_string())?;
    use std::io::Write;
    temp_file
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    temp_file.sync_all().map_err(|error| error.to_string())?;
    drop(temp_file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| error.to_string())?;
    }
    std::fs::rename(temp_path, config_path).map_err(|error| error.to_string())?;
    Ok(())
}

impl Drop for CoreBridge {
    fn drop(&mut self) {
        if let Ok(mut io) = self.io.try_lock()
            && let Some(child) = io.child.take()
        {
            child.kill();
        }
    }
}

#[tauri::command]
fn profile_info(bridge: State<'_, CoreBridge>) -> ProfileInfo {
    bridge.profile.clone()
}

#[tauri::command]
async fn configure_account(
    bridge: State<'_, CoreBridge>,
    setup: AccountSetup,
) -> Result<(), String> {
    if bridge.profile.account_id.is_some() {
        return Err("this profile already has an account".into());
    }
    let profile_dir = bridge.profile_dir.clone();
    let external = bridge.external_config;
    tauri::async_runtime::spawn_blocking(move || {
        save_account_with(profile_dir.clone(), setup, external, |account, password| {
            credential_store::store_password_scoped(
                &profile_dir,
                account,
                credential_store::CredentialProtocol::Imap,
                password,
            )
        })
    })
    .await
    .map_err(|_| "account setup failed")?
}

#[cfg(all(test, any(target_os = "linux", target_os = "windows")))]
fn store_password(account: &str, password: &str) -> Result<(), String> {
    keyring::Entry::new(IMAP_CREDENTIAL_SERVICE, account)
        .map_err(|_| "credential manager is unavailable".to_owned())?
        .set_password(password)
        .map_err(|_| "credential manager could not save the password".to_owned())
}

fn replace_password(
    profile: &ProfileInfo,
    password: &str,
    save: impl FnOnce(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    let account = profile
        .account_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or("no account is configured")?;
    if password.is_empty() || password.len() > 1024 {
        return Err("invalid password".into());
    }
    save(account, password)
}

#[tauri::command]
async fn update_password(bridge: State<'_, CoreBridge>, password: String) -> Result<(), String> {
    let profile = bridge.profile.clone();
    let profile_dir = bridge.profile_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        replace_password(&profile, &password, |account, secret| {
            credential_store::store_password_scoped(
                &profile_dir,
                account,
                credential_store::CredentialProtocol::Imap,
                secret,
            )
        })
    })
    .await
    .map_err(|_| "password update failed")?
}

#[tauri::command]
async fn export_events(bridge: State<'_, CoreBridge>) -> Result<event_export::Exported, String> {
    event_export::export(&bridge.profile_dir.join("exports"), |params| {
        bridge.call("export_interactions", params)
    })
    .await
}

#[tauri::command]
async fn core_available(bridge: State<'_, CoreBridge>) -> Result<bool, String> {
    Ok(bridge.io.lock().await.child.is_some())
}

#[tauri::command]
async fn core_rpc(
    bridge: State<'_, CoreBridge>,
    method: String,
    params: Value,
) -> Result<Value, rpc_reply::ApplicationError> {
    if !protocol_contract::desktop_allowed(&method) {
        return Err(rpc_reply::ApplicationError {
            message: "method is not available to the desktop UI".into(),
            code: "INVALID_ARGUMENT".into(),
            retryable: false,
            suggested_action: "Use a method advertised for the desktop client.".into(),
        });
    }
    bridge.call_structured(&method, params).await
}

#[tauri::command]
fn get_update_status() -> updater::UpdateStatus {
    updater::initial_status(env!("CARGO_PKG_VERSION"))
}

fn main() {
    let selected_profile = profile_directory::parse(std::env::var_os("HEED_PROFILE_DIR"))
        .unwrap_or_else(|error| {
            eprintln!("{error}");
            std::process::exit(2);
        });
    let mut context = tauri::generate_context!();
    if let Some(profile) = &selected_profile {
        profile_directory::prepare(profile).unwrap_or_else(|error| {
            eprintln!("HEED_PROFILE_DIR could not be prepared: {error}");
            std::process::exit(2);
        });
    }
    let selected_windows =
        desktop_windows::defer(context.config_mut(), selected_profile.as_deref());
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_process::init())
        .setup(move |app| {
            // Finish all fallible WebView creation before spawning the core.
            for window in &selected_windows {
                tauri::WebviewWindowBuilder::from_config(app, &window.config)?
                    .data_directory(window.directory.clone())
                    .build()?;
            }
            let bridge = CoreBridge::start(app, selected_profile.as_deref())
                .map_err(std::io::Error::other)?;
            app.manage(bridge);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            profile_info,
            configure_account,
            update_password,
            export_events,
            core_rpc,
            core_available,
            get_update_status
        ])
        .run(context)
        .expect("Heed desktop failed");
}

#[cfg(test)]
mod tests {
    use super::{
        AccountSetup, FrameReader, ProfileInfo, SavedImapConfig, replace_password, validate_setup,
    };
    use serde_json::json;

    #[test]
    fn external_config_requires_complete_valid_connection_fields() {
        let root = std::env::temp_dir().join(format!(
            "heed-config-schema-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("external.json");
        let valid = json!({"account_id":"external","mailbox":"INBOX","host":"localhost", "port":143,
                           "username":"external","transport":"local_plaintext"});
        let mut bad = vec![];
        for field in [
            "account_id",
            "mailbox",
            "host",
            "port",
            "username",
            "transport",
        ] {
            let mut value = valid.clone();
            value.as_object_mut().unwrap().remove(field);
            bad.push(value);
        }
        for (field, value) in [
            ("port", json!(0)),
            ("port", json!(70000)),
            ("port", json!("143")),
            ("username", json!("")),
            ("host", json!("remote.invalid")),
            ("transport", json!("unknown")),
            ("mailbox", json!("\n")),
        ] {
            let mut config = valid.clone();
            config[field] = value;
            bad.push(config);
        }
        for config in bad {
            std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
            assert!(
                super::read_account_config(&root, Some(path.clone().into_os_string()))
                    .account
                    .is_none()
            );
        }
        std::fs::write(&path, serde_json::to_vec(&valid).unwrap()).unwrap();
        assert_eq!(
            super::read_account_config(&root, Some(path.into_os_string()))
                .account
                .unwrap()
                .account_id,
            "external"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn configuration_override_selects_identity_and_never_writes_first_setup() {
        use super::{read_account_config, save_account_with};
        let root = std::env::temp_dir().join(format!(
            "heed-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let local = root.join("imap.json");
        let external = root.join("external.json");
        std::fs::write(&local, br#"{"account_id":"local","mailbox":"INBOX"}"#).unwrap();
        std::fs::write(&external, br#"{"account_id":"external","mailbox":"Other","host":"localhost","port":143,"username":"external","transport":"local_plaintext"}"#).unwrap();
        let normal = read_account_config(&root, None);
        assert!(!normal.external);
        assert_eq!(normal.account.unwrap().account_id, "local");
        let overridden = read_account_config(&root, Some(external.clone().into_os_string()));
        assert!(overridden.external);
        assert_eq!(overridden.path, external);
        let identity = overridden.account.unwrap();
        assert_eq!(identity.account_id, "external");
        let profile = ProfileInfo {
            account_id: Some(identity.account_id),
            mailbox: Some(identity.mailbox),
            online: false,
            setup_blocked: false,
            credential_error: None,
        };
        replace_password(&profile, "synthetic", |account, _| {
            assert_eq!(account, "external");
            Ok(())
        })
        .unwrap();
        let make_setup = || AccountSetup {
            account_id: "new".into(),
            host: "localhost".into(),
            port: 143,
            username: "new".into(),
            mailbox: "INBOX".into(),
            transport: "local_plaintext".into(),
            password: "synthetic".into(),
        };
        std::fs::remove_file(&local).unwrap();
        for invalid in [None, Some(b"bad JSON".as_slice())] {
            if let Some(bytes) = invalid {
                std::fs::write(&external, bytes).unwrap();
            } else {
                std::fs::remove_file(&external).unwrap();
            }
            let before = std::fs::read(&external).ok();
            let config = read_account_config(&root, Some(external.clone().into_os_string()));
            assert!(config.account.is_none());
            let error = save_account_with(root.clone(), make_setup(), config.external, |_, _| {
                panic!("blocked setup must never store credentials")
            })
            .unwrap_err();
            assert!(error.contains("HEED_IMAP_CONFIG"));
            assert!(!local.exists() && !root.join("imap.json.tmp").exists());
            assert_eq!(std::fs::read(&external).ok(), before);
        }
        save_account_with(root.clone(), make_setup(), false, |account, _| {
            assert_eq!(account, "new");
            Ok(())
        })
        .unwrap();
        let saved = std::fs::read_to_string(&local).unwrap();
        assert!(!saved.contains("synthetic") && !saved.contains("password"));
        assert_eq!(
            read_account_config(&root, None).account.unwrap().account_id,
            "new"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // Run only via scripts/test-native-credentials.py: it owns a private D-Bus
    // session, keyring directory, and profile. Normal cargo test never uses a vault.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an isolated Secret Service; use scripts/test-native-credentials.py"]
    fn native_credentials_roundtrip() {
        use super::{IMAP_CREDENTIAL_SERVICE, save_account, store_password};
        use std::process::Command;
        assert_eq!(
            std::env::var("HEED_ISOLATED_CREDENTIAL_TEST").as_deref(),
            Ok("1")
        );
        let root = std::path::PathBuf::from(std::env::var_os("HEED_CREDENTIAL_TEST_DIR").unwrap());
        let profile_dir = root.join("profile");
        std::fs::create_dir(&profile_dir).unwrap();
        let account = format!("heed-isolated-test-{}", std::process::id());
        let make_setup = || AccountSetup {
            account_id: account.clone(),
            host: "127.0.0.1".into(),
            port: 3143,
            username: "synthetic-user".into(),
            mailbox: "INBOX".into(),
            transport: "local_plaintext".into(),
            password: "synthetic-first-secret".into(),
        };
        save_account(profile_dir.clone(), make_setup()).unwrap();
        let config_before = std::fs::read(profile_dir.join("imap.json")).unwrap();
        assert!(!String::from_utf8_lossy(&config_before).contains("secret"));
        assert!(!String::from_utf8_lossy(&config_before).contains("password"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(profile_dir.join("imap.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let entry = keyring::Entry::new(IMAP_CREDENTIAL_SERVICE, &account).unwrap();
        assert_eq!(entry.get_password().unwrap(), "synthetic-first-secret");
        assert!(save_account(profile_dir.clone(), make_setup()).is_err());
        assert_eq!(entry.get_password().unwrap(), "synthetic-first-secret");
        let read_in_new_process = |expected: &str| {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "tests::native_credential_child_read",
                ])
                .env("HEED_CREDENTIAL_EXPECTED", expected)
                .status()
                .unwrap();
            assert!(status.success(), "fresh-process credential read failed");
        };
        read_in_new_process("synthetic-first-secret");
        entry.delete_credential().unwrap();
        assert!(matches!(entry.get_password(), Err(keyring::Error::NoEntry)));
        let profile = ProfileInfo {
            account_id: Some(account),
            mailbox: Some("INBOX".into()),
            online: false,
            setup_blocked: false,
            credential_error: None,
        };
        replace_password(&profile, "synthetic-recovered-secret", store_password).unwrap();
        read_in_new_process("synthetic-recovered-secret");
        replace_password(&profile, "synthetic-replaced-secret", store_password).unwrap();
        read_in_new_process("synthetic-replaced-secret");
        assert_eq!(
            std::fs::read(profile_dir.join("imap.json")).unwrap(),
            config_before
        );
        entry.delete_credential().unwrap();
        assert!(matches!(entry.get_password(), Err(keyring::Error::NoEntry)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "child of the isolated credential roundtrip test"]
    fn native_credential_child_read() {
        assert_eq!(
            std::env::var("HEED_ISOLATED_CREDENTIAL_TEST").as_deref(),
            Ok("1")
        );
        let root = std::path::PathBuf::from(std::env::var_os("HEED_CREDENTIAL_TEST_DIR").unwrap());
        let account: super::AccountLocation =
            serde_json::from_slice(&std::fs::read(root.join("profile/imap.json")).unwrap())
                .unwrap();
        let actual = keyring::Entry::new(super::IMAP_CREDENTIAL_SERVICE, &account.account_id)
            .unwrap()
            .get_password()
            .unwrap();
        assert_eq!(actual, std::env::var("HEED_CREDENTIAL_EXPECTED").unwrap());
    }

    #[test]
    fn password_recovery_uses_configured_identity_and_propagates_store_failure() {
        let mut profile = ProfileInfo {
            account_id: None,
            mailbox: None,
            online: false,
            setup_blocked: false,
            credential_error: None,
        };
        assert!(replace_password(&profile, "secret", |_, _| panic!("must not write")).is_err());
        profile.account_id = Some("configured-account".into());
        for secret in ["".to_owned(), "x".repeat(1025)] {
            assert!(replace_password(&profile, &secret, |_, _| panic!("must not write")).is_err());
        }
        let mut written = false;
        replace_password(&profile, "replacement", |account, secret| {
            assert_eq!(account, "configured-account");
            assert_eq!(secret, "replacement");
            written = true;
            Ok(())
        })
        .unwrap();
        assert!(written);
        assert_eq!(
            replace_password(&profile, "replacement", |_, _| Err("locked store".into())),
            Err("locked store".into())
        );
    }

    #[test]
    fn framed_rpc_reassembles_split_and_adjacent_chunks() {
        let payload = serde_json::to_vec(&json!({"id": 1, "result": {"body": "Hello"}})).unwrap();
        let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
        frame.extend(payload);
        let mut reader = FrameReader::new();
        assert!(reader.push(&frame[..2]).unwrap().is_empty());
        assert!(reader.push(&frame[2..6]).unwrap().is_empty());
        let mut twice = frame[6..].to_vec();
        twice.extend(&frame);
        let replies = reader.push(&twice).unwrap();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[1]["result"]["body"], "Hello");
    }

    #[test]
    fn account_setup_rejects_remote_plaintext_and_does_not_serialize_password() {
        let mut setup = AccountSetup {
            account_id: "test-account".into(),
            host: "mail.example.test".into(),
            port: 143,
            username: "test".into(),
            mailbox: "INBOX".into(),
            transport: "local_plaintext".into(),
            password: "secret-sentinel".into(),
        };
        assert!(validate_setup(&setup).is_err());
        setup.transport = "start_tls".into();
        assert!(validate_setup(&setup).is_ok());
        let config = SavedImapConfig {
            account_id: &setup.account_id,
            host: &setup.host,
            port: setup.port,
            username: &setup.username,
            mailbox: &setup.mailbox,
            transport: &setup.transport,
        };
        let serialized = serde_json::to_string(&config).unwrap();
        assert!(!serialized.contains("secret-sentinel"));
        assert!(!serialized.contains("password"));
    }
}
