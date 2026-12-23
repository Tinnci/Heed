//! Redacted, typed failures at storage and remote adapter boundaries.
use crate::{
    error::CoreError,
    remote_work::{RemoteControl, RemoteFailure},
};
use std::{error::Error, fmt};

pub type Result<T> = std::result::Result<T, ExecutionError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteError {
    Cancelled,
    DeadlineExceeded,
    ResolverBusy,
    LoginRejected,
    Transport,
    TransportTimeout,
    Tls,
    Protocol,
}
#[derive(Debug)]
pub enum ExecutionError {
    Local(CoreError),
    Remote(RemoteError),
}
impl ExecutionError {
    pub fn storage(error: Box<dyn Error>) -> Self {
        if error.is::<Self>() {
            return *error
                .downcast::<Self>()
                .expect("checked typed execution failure");
        }
        let error = crate::local_application::storage_error(error);
        Self::Local(
            *error
                .downcast::<CoreError>()
                .expect("storage boundary returns CoreError"),
        )
    }
    pub fn remote(error: Box<dyn Error>, control: &RemoteControl) -> Self {
        if let Some(failure) = control
            .check()
            .err()
            .or_else(|| crate::remote_work::failure(error.as_ref()))
        {
            return failure.into();
        }
        if let Some(error) = error.downcast_ref::<CoreError>() {
            return Self::Local(error.clone());
        }
        if let Some(error) = error.downcast_ref::<Self>() {
            return match error {
                Self::Local(e) => Self::Local(e.clone()),
                Self::Remote(e) => Self::Remote(*e),
            };
        }
        if matches!(
            error.downcast_ref::<crate::sync_error::SyncError>(),
            Some(crate::sync_error::SyncError::LoginRejected)
        ) {
            return Self::Remote(RemoteError::LoginRejected);
        }
        let io = error.downcast_ref::<std::io::Error>().or_else(|| {
            match error.downcast_ref::<imap::Error>() {
                Some(imap::Error::Io(e)) => Some(e),
                _ => None,
            }
        });
        let kind = if let Some(smtp) = error.downcast_ref::<lettre::transport::smtp::Error>() {
            if smtp.is_timeout() {
                RemoteError::TransportTimeout
            } else if smtp.is_tls() {
                RemoteError::Tls
            } else if smtp.is_response() {
                RemoteError::Protocol
            } else {
                RemoteError::Transport
            }
        } else if let Some(io) = io {
            if matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                RemoteError::TransportTimeout
            } else {
                RemoteError::Transport
            }
        } else if error.is::<native_tls::Error>() {
            RemoteError::Tls
        } else {
            RemoteError::Protocol
        };
        Self::Remote(kind)
    }
    pub fn application_error(&self) -> CoreError {
        match self {
            Self::Local(e) => e.clone(),
            Self::Remote(RemoteError::Cancelled) => CoreError::RemoteCancelled,
            Self::Remote(RemoteError::DeadlineExceeded | RemoteError::TransportTimeout) => {
                CoreError::RemoteTimeout
            }
            Self::Remote(RemoteError::ResolverBusy) => CoreError::Busy,
            Self::Remote(_) => CoreError::RemoteFailed,
        }
    }
}
impl From<CoreError> for ExecutionError {
    fn from(value: CoreError) -> Self {
        Self::Local(value)
    }
}
impl From<RemoteFailure> for ExecutionError {
    fn from(value: RemoteFailure) -> Self {
        Self::Remote(match value {
            RemoteFailure::Cancelled => RemoteError::Cancelled,
            RemoteFailure::DeadlineExceeded => RemoteError::DeadlineExceeded,
            RemoteFailure::ResolverBusy => RemoteError::ResolverBusy,
        })
    }
}
impl fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.application_error().fmt(f)
    }
}
impl Error for ExecutionError {}
