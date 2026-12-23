//! Isolate untrusted MIME parsing from the profile owner. Child has no database handle.
use crate::{
    application::Result,
    content::{self, ParsedContent},
    error::CoreError,
};
use std::{
    io::{self, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
pub const OUTPUT_LIMIT: usize = 64 * 1024 * 1024;
pub const WALL_TIME: Duration = Duration::from_secs(15);

struct ParserChild {
    child: Child,
    stopped: bool,
}
impl ParserChild {
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
    }
}
impl Drop for ParserChild {
    fn drop(&mut self) {
        self.stop();
        let _ = self.child.wait();
    }
}

pub fn parse_isolated(executable: &Path, raw: &[u8], timeout: Duration) -> Result<ParsedContent> {
    parse_controlled(executable, raw, timeout, &|| false)
}
pub fn parse_controlled(
    executable: &Path,
    raw: &[u8],
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<ParsedContent> {
    let timing = crate::runtime_metrics::Timer::track("parse_worker");
    if cancelled() {
        return Err(CoreError::TaskCancelled.into());
    }
    if raw.len() > content::MAX_MIME_BYTES {
        return Err(CoreError::ContentTooLarge.into());
    }
    let mut command = Command::new(executable);
    command
        .arg("parse-content")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.env_clear().env("LANG", "C").env("TZ", "UTC");
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                let limits = [
                    (libc::RLIMIT_AS, 512 * 1024 * 1024),
                    (libc::RLIMIT_CPU, 10),
                    (libc::RLIMIT_CORE, 0),
                    (libc::RLIMIT_FSIZE, 0),
                ];
                for (resource, bytes) in limits {
                    let limit = libc::rlimit {
                        rlim_cur: bytes as libc::rlim_t,
                        rlim_max: bytes as libc::rlim_t,
                    };
                    if libc::setrlimit(resource, &limit) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    let deadline = Instant::now() + timeout;
    let mut child = ParserChild {
        child: command.spawn()?,
        stopped: false,
    };
    let mut input = child.child.stdin.take().unwrap();
    let bytes = raw.to_vec();
    let writer = thread::spawn(move || input.write_all(&bytes));
    let output = child.child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = output
            .take((OUTPUT_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(result);
    });
    let errors = child.child.stderr.take().unwrap();
    let error_reader = thread::spawn(move || {
        let mut data = Vec::new();
        let _ = errors.take(4096).read_to_end(&mut data);
        data
    });
    let mut was_cancelled = false;
    let bytes = loop {
        if cancelled() {
            was_cancelled = true;
            break Err(mpsc::RecvTimeoutError::Disconnected);
        }
        if Instant::now() >= deadline {
            break Err(mpsc::RecvTimeoutError::Timeout);
        }
        match receiver.recv_timeout(
            Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
        ) {
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            result => break result,
        }
    };
    let timed_out = matches!(bytes, Err(mpsc::RecvTimeoutError::Timeout));
    let oversized = bytes
        .as_ref()
        .ok()
        .and_then(|r| r.as_ref().ok())
        .is_some_and(|b| b.len() > OUTPUT_LIMIT);
    if timed_out || oversized || was_cancelled {
        child.stop();
    }
    let status = loop {
        if let Some(status) = child.child.try_wait()? {
            break status;
        }
        if cancelled() {
            was_cancelled = true;
            child.stop();
        }
        if Instant::now() >= deadline || was_cancelled {
            child.stop();
            break child.child.wait()?;
        }
        thread::sleep(Duration::from_millis(5));
    };
    // Descendants must not keep an inherited pipe open past the parser's lifetime.
    child.stop();
    let _ = writer.join();
    let _ = reader.join();
    let diagnostic = error_reader.join().unwrap_or_default();
    if was_cancelled {
        timing.finish(crate::runtime_metrics::Outcome::Cancelled);
        return Err(CoreError::TaskCancelled.into());
    }
    if timed_out || Instant::now() >= deadline {
        timing.finish(crate::runtime_metrics::Outcome::Timeout);
        return Err(CoreError::ParserTimeout.into());
    }
    if oversized {
        return Err(CoreError::ContentTooLarge.into());
    }
    if !status.success() {
        let code = serde_json::from_slice::<serde_json::Value>(&diagnostic)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned));
        return Err(match code.as_deref() {
            Some("CONTENT_TOO_LARGE") => CoreError::ContentTooLarge,
            Some("PARSE_FAILED") => CoreError::ParseFailed,
            _ => CoreError::ParserCrashed,
        }
        .into());
    }
    let bytes = bytes.map_err(|_| CoreError::ParserCrashed)??;
    let parsed: ParsedContent =
        serde_json::from_slice(&bytes).map_err(|_| CoreError::ParseFailed)?;
    if parsed.source_id != content::digest(raw) || parsed.parser_version != content::PARSER_VERSION
    {
        return Err(CoreError::ContentChanged.into());
    }
    timing.finish(crate::runtime_metrics::Outcome::Ok);
    Ok(parsed)
}

/// Internal subprocess entry: input and output are bounded by the parent, no RPC or profile.
pub fn child_main() -> Result<()> {
    std::panic::set_hook(Box::new(|_| {}));
    crate::worker_sandbox::enter()?;
    let mut raw = Vec::new();
    io::stdin()
        .lock()
        .take((content::MAX_MIME_BYTES + 1) as u64)
        .read_to_end(&mut raw)?;
    let parsed = content::parse(&raw)?;
    serde_json::to_writer(io::stdout().lock(), &parsed)?;
    Ok(())
}
