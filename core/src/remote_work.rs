//! Per-operation monotonic deadlines and explicit cancellation. No mail data or
//! credentials are retained in these controls or their errors.
use crate::{application::Result, error::CoreError};
use std::{
    collections::HashMap,
    error::Error,
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteFailure {
    DeadlineExceeded,
    Cancelled,
    ResolverBusy,
}
impl RemoteFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::DeadlineExceeded => "imap_deadline_exceeded",
            Self::Cancelled => "imap_cancelled",
            Self::ResolverBusy => "imap_resolver_busy",
        }
    }
    pub fn io(self) -> std::io::Error {
        std::io::Error::new(
            match self {
                Self::DeadlineExceeded => std::io::ErrorKind::TimedOut,
                // Interrupted is retried by read_exact/write_all and would spin.
                Self::Cancelled => std::io::ErrorKind::ConnectionAborted,
                Self::ResolverBusy => std::io::ErrorKind::WouldBlock,
            },
            self,
        )
    }
}
impl fmt::Display for RemoteFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl Error for RemoteFailure {}

#[derive(Clone)]
pub struct RemoteControl {
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
}
impl RemoteControl {
    pub fn new(timeout: Duration) -> Self {
        Self {
            deadline: Instant::now() + timeout,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn check(&self) -> std::result::Result<(), RemoteFailure> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(RemoteFailure::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(RemoteFailure::DeadlineExceeded)
        } else {
            Ok(())
        }
    }
    pub fn remaining(&self) -> std::result::Result<Duration, RemoteFailure> {
        self.check()?;
        Ok(self.deadline.saturating_duration_since(Instant::now()))
    }
    /// Preserve known successful results (e.g. confirmed flags) even if optional
    /// logout reached the deadline. Reclassify failures with this operation's cause.
    pub fn result<T>(&self, result: Result<T>) -> Result<T> {
        result.map_err(|error| self.check().err().map_or(error, |cause| cause.into()))
    }
}

pub fn configured_timeout(maximum: Duration) -> Result<Duration> {
    let seconds = std::env::var("HEED_IMAP_OPERATION_TIMEOUT_SECONDS")
        .ok()
        .map(|s| s.parse::<u64>())
        .transpose()
        .map_err(|_| CoreError::InvalidArgument("invalid IMAP operation timeout".into()))?
        .unwrap_or(60);
    if !(1..=300).contains(&seconds) {
        return Err(CoreError::InvalidArgument(
            "IMAP operation timeout must be 1..300 seconds".into(),
        )
        .into());
    }
    Ok(Duration::from_secs(seconds).min(maximum))
}

/// imap's pinned error type does not implement source(), so inspect its I/O
/// variant explicitly. Never infer cancellation from server-provided text.
pub fn failure(error: &(dyn Error + 'static)) -> Option<RemoteFailure> {
    if let Some(crate::execution::ExecutionError::Remote(kind)) =
        error.downcast_ref::<crate::execution::ExecutionError>()
    {
        use crate::execution::RemoteError;
        return match kind {
            RemoteError::Cancelled => Some(RemoteFailure::Cancelled),
            RemoteError::DeadlineExceeded => Some(RemoteFailure::DeadlineExceeded),
            RemoteError::ResolverBusy => Some(RemoteFailure::ResolverBusy),
            _ => None,
        };
    }
    let mut current = Some(error);
    for _ in 0..8 {
        let cause = current?;
        if let Some(f) = cause.downcast_ref::<RemoteFailure>() {
            return Some(*f);
        }
        current = if let Some(imap::Error::Io(io)) = cause.downcast_ref::<imap::Error>() {
            io.get_ref().map(|e| e as &(dyn Error + 'static))
        } else if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            io.get_ref().map(|e| e as &(dyn Error + 'static))
        } else {
            cause.source()
        };
    }
    None
}
pub fn application_error(error: Box<dyn Error>) -> Box<dyn Error> {
    match failure(error.as_ref()) {
        Some(RemoteFailure::DeadlineExceeded) => CoreError::RemoteTimeout.into(),
        Some(RemoteFailure::Cancelled) => CoreError::RemoteCancelled.into(),
        Some(RemoteFailure::ResolverBusy) => CoreError::Busy.into(),
        None => error,
    }
}

#[derive(Default)]
pub struct RemoteTasks {
    next: AtomicU64,
    active: Mutex<HashMap<u64, RemoteControl>>,
}
pub struct RemoteTask {
    registry: Arc<RemoteTasks>,
    id: u64,
    pub control: RemoteControl,
}
impl RemoteTasks {
    pub fn start(self: &Arc<Self>, timeout: Duration) -> Result<RemoteTask> {
        let control = RemoteControl::new(timeout);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.active
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?
            .insert(id, control.clone());
        Ok(RemoteTask {
            registry: Arc::clone(self),
            id,
            control,
        })
    }
    /// Cancel only the current snapshot. Future operations get fresh tokens;
    /// this neither pauses polling nor removes queued durable intent.
    pub fn cancel_all(&self) -> Result<usize> {
        let active = self
            .active
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?;
        let mut count = 0;
        for control in active.values() {
            if control.check().is_ok() {
                control.cancel();
                count += 1;
            }
        }
        Ok(count)
    }
}
impl Drop for RemoteTask {
    fn drop(&mut self) {
        if let Ok(mut active) = self.registry.active.lock() {
            active.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_snapshot_does_not_poison_future_work_and_io_is_not_retried() {
        let tasks = Arc::new(RemoteTasks::default());
        let a = tasks.start(Duration::from_secs(1)).unwrap();
        let b = tasks.start(Duration::from_secs(1)).unwrap();
        assert_eq!(tasks.cancel_all().unwrap(), 2);
        assert_eq!(a.control.check(), Err(RemoteFailure::Cancelled));
        assert_ne!(
            RemoteFailure::Cancelled.io().kind(),
            std::io::ErrorKind::Interrupted
        );
        assert_eq!(tasks.cancel_all().unwrap(), 0);
        drop(a);
        drop(b);
        let c = tasks.start(Duration::from_secs(1)).unwrap();
        assert!(c.control.check().is_ok());
        drop(c);
        assert_eq!(tasks.cancel_all().unwrap(), 0);
        let wrapped = imap::Error::Io(RemoteFailure::Cancelled.io());
        assert_eq!(failure(&wrapped), Some(RemoteFailure::Cancelled));
        assert_eq!(
            application_error(wrapped.into())
                .downcast_ref::<CoreError>()
                .unwrap()
                .code(),
            "REMOTE_CANCELLED"
        );
    }
}
