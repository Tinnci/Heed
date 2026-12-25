//! Private, per-profile Unix transport. The caller holds the profile's database lock.
//! Stdio remains available on all platforms; shared transport is opt-in.
#[cfg(unix)]
mod unix {
    use crate::protocol::{read_frame, write_response};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        io::{self, Read, Write},
        os::unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt},
            net::{UnixListener, UnixStream},
        },
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    const CLIENTS: usize = 16;
    const DEADLINE: Duration = Duration::from_secs(90);
    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    pub fn canonical_profile(path: &Path) -> io::Result<PathBuf> {
        if path.exists() {
            return fs::canonicalize(path);
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        Ok(fs::canonicalize(parent)?.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("missing database filename"))?,
        ))
    }

    pub fn endpoint(path: &Path) -> io::Result<PathBuf> {
        // Effective UID is the OS authority used by Unix directory/socket permissions.
        let uid = unsafe { libc::geteuid() };
        let directory = std::env::temp_dir().join(format!("heed-owner-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let metadata = fs::symlink_metadata(&directory)?;
        if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "owner runtime directory must be owned by this user with mode 0700",
            ));
        }
        let canonical = canonical_profile(path)?;
        use std::os::unix::ffi::OsStrExt;
        let hash = format!("{:x}", Sha256::digest(canonical.as_os_str().as_bytes()));
        Ok(directory.join(format!("{}.sock", &hash[..32])))
    }

    fn attach(stream: &mut UnixStream, configuration: Option<&str>) -> Result<()> {
        stream.set_read_timeout(Some(DEADLINE))?;
        stream.set_write_timeout(Some(DEADLINE))?;
        write_response(
            stream,
            &json!({"transport":"heed-local-owner","version":1,"configuration":configuration}),
        )?;
        let reply: Value =
            serde_json::from_slice(&read_frame(stream)?.ok_or("owner closed during handshake")?)?;
        if let Some(error) = reply.get("error") {
            return Err(match error["code"].as_str() {
                Some("CORE_BUSY") => "CORE_BUSY: local owner has reached its client limit",
                _ => "OWNER_CONFIGURATION_MISMATCH: close clients and let the owner stop before changing its IMAP configuration",
            }.into());
        }
        if reply["transport"] != "heed-local-owner" || reply["version"] != 1 {
            return Err("invalid local owner handshake".into());
        }
        Ok(())
    }

    pub fn proxy(
        path: &Path,
        config_path: Option<&str>,
        configuration: Option<&str>,
        password: Option<&str>,
    ) -> Result<()> {
        let socket = endpoint(path)?;
        let mut child = None;
        let mut startup_failure = None;
        let started = Instant::now();
        let mut stream = loop {
            match UnixStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    if child.is_none() {
                        let mut command = Command::new(std::env::current_exe()?);
                        command
                            .arg("owner")
                            .arg(canonical_profile(path)?)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::piped())
                            .env_remove("HEED_IMAP_PASSWORD");
                        if let Some(config) = config_path {
                            command.arg(config);
                        }
                        if let Some(secret) = password {
                            use std::os::unix::io::FromRawFd;
                            use std::os::unix::process::CommandExt;
                            let mut fds = [0 as libc::c_int; 2];
                            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                                return Err(io::Error::last_os_error().into());
                            }
                            let read_fd = fds[0];
                            let write_fd = fds[1];
                            let read_file = unsafe { fs::File::from_raw_fd(read_fd) };
                            let mut writer = unsafe { fs::File::from_raw_fd(write_fd) };
                            command.arg("--password-fd").arg(read_fd.to_string());
                            unsafe {
                                command.pre_exec(move || {
                                    libc::close(write_fd);
                                    let flags = libc::fcntl(read_fd, libc::F_GETFD);
                                    if flags >= 0 {
                                        libc::fcntl(
                                            read_fd,
                                            libc::F_SETFD,
                                            flags & !libc::FD_CLOEXEC,
                                        );
                                    }
                                    Ok(())
                                });
                            }
                            let spawned = command.spawn()?;
                            drop(read_file);
                            let _ = writer.write_all(secret.as_bytes());
                            let _ = writer.write_all(b"\n");
                            let _ = writer.flush();
                            child = Some(spawned);
                        } else {
                            child = Some(command.spawn()?);
                        }
                    }
                    if startup_failure.is_none()
                        && let Some(status) = child.as_mut().unwrap().try_wait()?
                    {
                        // Another contender can win startup. Try its endpoint before reporting failure.
                        if let Ok(stream) = UnixStream::connect(&socket) {
                            break stream;
                        }
                        let mut diagnostic = String::new();
                        if let Some(errors) = child.as_mut().unwrap().stderr.take() {
                            errors.take(8192).read_to_string(&mut diagnostic)?;
                        }
                        startup_failure = Some(format!(
                            "owner failed to start ({status}): {}",
                            diagnostic.trim()
                        ));
                    }
                    // A contender can lose the database lock just before the winner binds.
                    if started.elapsed() > Duration::from_secs(1)
                        && let Some(error) = startup_failure
                    {
                        return Err(error.into());
                    }
                    if started.elapsed() > Duration::from_secs(10) {
                        return Err("local owner startup timed out".into());
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(e.into()),
            }
        };
        attach(&mut stream, configuration)?;
        let _control = if std::env::var_os("HEED_CONTROL_ADDRESS").is_some() {
            let mut control_stream = UnixStream::connect(&socket)?;
            attach(&mut control_stream, configuration)?;
            control_stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            control_stream.set_write_timeout(Some(Duration::from_secs(5)))?;
            crate::control_channel::start(move |frame| {
                let result = (|| -> std::io::Result<Value> {
                    control_stream.write_all(&(frame.len() as u32).to_be_bytes())?;
                    control_stream.write_all(frame)?;
                    let reply = read_frame(&mut control_stream)?
                        .ok_or_else(|| io::Error::other("owner disconnected"))?;
                    serde_json::from_slice(&reply).map_err(io::Error::other)
                })();
                result.unwrap_or_else(|_| serde_json::json!({"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"owner control unavailable"}}))
            })?
        } else {
            None
        };
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        while let Some(frame) = read_frame(&mut input)? {
            stream.write_all(&(frame.len() as u32).to_be_bytes())?;
            stream.write_all(&frame)?;
            stream.flush()?;
            let response = read_frame(&mut stream)?.ok_or("owner disconnected")?;
            output.write_all(&(response.len() as u32).to_be_bytes())?;
            output.write_all(&response)?;
            output.flush()?;
        }
        Ok(())
    }

    struct SocketGuard(PathBuf);
    impl Drop for SocketGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    struct ClientGuard(Arc<AtomicUsize>);
    impl Drop for ClientGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    pub fn serve(
        path: &Path,
        configuration: Option<String>,
        response: impl Fn(&[u8]) -> Value + Send + Sync + 'static,
        ready_to_stop: impl Fn() -> bool,
    ) -> Result<()> {
        let socket = endpoint(path)?;
        // Only the database lock owner may unlink a stale socket, never an arbitrary file/symlink.
        match fs::symlink_metadata(&socket) {
            Ok(m) if m.file_type().is_socket() => fs::remove_file(&socket)?,
            Ok(_) => return Err("owner endpoint exists and is not a socket".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let listener = UnixListener::bind(&socket)?;
        let _socket_guard = SocketGuard(socket);
        listener.set_nonblocking(true)?;
        let response = Arc::new(response);
        let count = Arc::new(AtomicUsize::new(0));
        let configuration = Arc::new(configuration);
        let idle_seconds: u64 = std::env::var("HEED_OWNER_IDLE_SECONDS")
            .ok()
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(10);
        if !(1..=3600).contains(&idle_seconds) {
            return Err("HEED_OWNER_IDLE_SECONDS must be 1..3600".into());
        }
        let mut idle_since = Instant::now();
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // On macOS/BSD, accepted sockets inherit O_NONBLOCK from a non-blocking listener.
                    let _ = stream.set_nonblocking(false);
                    idle_since = Instant::now();
                    if count
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                            (n < CLIENTS).then_some(n + 1)
                        })
                        .is_err()
                    {
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                        let _ = write_response(
                            &mut stream,
                            &json!({"error":{"code":"CORE_BUSY","retryable":true}}),
                        );
                        continue;
                    }
                    let guard = ClientGuard(Arc::clone(&count));
                    let response = Arc::clone(&response);
                    let configuration = Arc::clone(&configuration);
                    thread::spawn(move || {
                        let _guard = guard;
                        let started = Instant::now();
                        let result = (|| -> Result<()> {
                            stream.set_read_timeout(Some(DEADLINE))?;
                            stream.set_write_timeout(Some(DEADLINE))?;
                            let hello: Value = serde_json::from_slice(
                                &read_frame(&mut stream)?.ok_or("missing owner handshake")?,
                            )?;
                            if hello["transport"] != "heed-local-owner" || hello["version"] != 1 {
                                return Err("invalid owner handshake".into());
                            }
                            let requested = hello["configuration"].as_str();
                            if requested.is_some() && requested != configuration.as_deref() {
                                crate::runtime_metrics::observe_outcome(
                                    "owner_client_error",
                                    started.elapsed(),
                                    crate::runtime_metrics::Outcome::Err,
                                );
                                write_response(
                                    &mut stream,
                                    &json!({"error":{"code":"OWNER_CONFIGURATION_MISMATCH"}}),
                                )?;
                                return Ok(());
                            }
                            write_response(
                                &mut stream,
                                &json!({"transport":"heed-local-owner","version":1,"pid":std::process::id(),"max_clients":CLIENTS}),
                            )?;
                            // Established clients can remain connected without polling (e.g. suspend).
                            stream.set_read_timeout(None)?;
                            while let Some(frame) = read_frame(&mut stream)? {
                                write_response(&mut stream, &response(&frame))?;
                            }
                            Ok(())
                        })();
                        crate::runtime_metrics::observe("owner_client", started.elapsed());
                        if result.is_err() {
                            crate::runtime_metrics::observe_outcome(
                                "owner_client_error",
                                started.elapsed(),
                                crate::runtime_metrics::Outcome::Err,
                            );
                        }
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
            if count.load(Ordering::SeqCst) > 0 {
                idle_since = Instant::now();
            } else if idle_since.elapsed() >= Duration::from_secs(idle_seconds) && ready_to_stop() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        // Stop accepting before waiting for derivation workers to release the profile.
        drop(listener);
        drop(response);
        drop(ready_to_stop);
        Ok(())
    }
}
#[cfg(unix)]
pub use unix::*;

/// Deterministic, user-scoped Windows Named Pipe name matching the owner isolation contract.
pub fn windows_pipe_name(sid: &str, path: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    let sid_hash = format!("{:x}", Sha256::digest(sid.as_bytes()));
    let path_hash = format!("{:x}", Sha256::digest(path.to_string_lossy().as_bytes()));
    format!(
        r"\\.\pipe\heed-owner-{}-{}",
        &sid_hash[..16],
        &path_hash[..32]
    )
}

#[cfg(not(unix))]
mod windows_stub {
    use std::path::Path;

    pub const UNSUPPORTED_TRANSPORT: &str = "shared-core IPC on Windows Named Pipes is not yet active; use default exclusive stdio mode";

    pub fn endpoint_name(sid: &str, path: &Path) -> String {
        super::windows_pipe_name(sid, path)
    }
}

#[cfg(not(unix))]
pub use windows_stub::*;

#[cfg(test)]
mod pipe_contract_tests {
    use super::windows_pipe_name;
    use std::path::Path;

    #[test]
    fn windows_pipe_name_is_deterministic_and_isolated_by_sid_and_path() {
        let same_path = Path::new(r"C:\Shared\heed\profile.sqlite");
        let user_a = windows_pipe_name("S-1-5-21-1001", same_path);
        let user_b = windows_pipe_name("S-1-5-21-1002", same_path);
        assert!(user_a.starts_with(r"\\.\pipe\heed-owner-"));
        assert_eq!(user_a, windows_pipe_name("S-1-5-21-1001", same_path));
        assert_ne!(user_a, user_b);

        let other_path = windows_pipe_name(
            "S-1-5-21-1001",
            Path::new(r"C:\Users\alice\heed\profile.sqlite"),
        );
        assert_ne!(user_a, other_path);
    }
}
