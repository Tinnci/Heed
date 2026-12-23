//! Stable, redacted facts about synchronization failures, not retry policy.
use std::error::Error;
use std::fmt;

#[derive(Debug)]
pub enum SyncError {
    /// A tagged NO at LOGIN; may be credentials, account policy or server limits.
    LoginRejected,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("imap_login_rejected")
    }
}

impl Error for SyncError {}

/// Call only at a synchronization LOGIN boundary. A NO during EXAMINE/FETCH is
/// not authentication evidence. Never retain arbitrary LOGIN refusal text.
pub(crate) fn login_failure(error: imap::Error) -> Box<dyn Error> {
    match error {
        imap::Error::No(_) => Box::new(SyncError::LoginRejected),
        other => Box::new(other),
    }
}

pub fn sync_error_code(error: &(dyn Error + 'static)) -> &'static str {
    if let Some(error) = error.downcast_ref::<crate::execution::ExecutionError>() {
        use crate::execution::{ExecutionError, RemoteError};
        return match error {
            ExecutionError::Remote(RemoteError::Cancelled) => "imap_cancelled",
            ExecutionError::Remote(RemoteError::DeadlineExceeded) => "imap_deadline_exceeded",
            ExecutionError::Remote(RemoteError::ResolverBusy) => "imap_resolver_busy",
            ExecutionError::Remote(RemoteError::LoginRejected) => "imap_login_rejected",
            _ => "imap_sync_failed",
        };
    }
    if let Some(failure) = crate::remote_work::failure(error) {
        return failure.code();
    }
    match error.downcast_ref::<SyncError>() {
        Some(SyncError::LoginRejected) => "imap_login_rejected",
        None => "imap_sync_failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor, Read, Write};

    struct Wire(Cursor<Vec<u8>>);
    impl Read for Wire {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.read(bytes)
        }
    }
    impl Write for Wire {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_login_no_is_classified_and_refusal_text_is_discarded() {
        for (reply, expected) in [
            (
                "a1 NO [AUTHENTICATIONFAILED] private-server-text\r\n",
                "imap_login_rejected",
            ),
            (
                "a1 NO [UNAVAILABLE] private-server-text\r\n",
                "imap_login_rejected",
            ),
            ("a1 BAD private-server-text\r\n", "imap_sync_failed"),
            ("* BYE private-server-text\r\n", "imap_sync_failed"),
            ("", "imap_sync_failed"),
        ] {
            let mut client = imap::Client::new(Wire(Cursor::new(
                format!("* OK ready\r\n{reply}").into_bytes(),
            )));
            client.read_greeting().unwrap();
            let error = match client.login("synthetic-user", "synthetic-password") {
                Err((error, _)) => login_failure(error),
                Ok(_) => panic!("unexpected successful login"),
            };
            assert_eq!(sync_error_code(error.as_ref()), expected);
            if expected == "imap_login_rejected" {
                assert_eq!(error.to_string(), expected);
                assert!(!format!("{error:?}").contains("private-server-text"));
            }
        }
    }

    #[test]
    fn post_login_no_and_local_errors_remain_generic() {
        let wire = "* OK ready\r\na1 OK logged in\r\na2 NO mailbox private-text\r\n";
        let mut client = imap::Client::new(Wire(Cursor::new(wire.as_bytes().to_vec())));
        client.read_greeting().unwrap();
        let mut session = client
            .login("test", "test")
            .unwrap_or_else(|_| panic!("login failed"));
        let error = session.examine("INBOX").unwrap_err();
        assert_eq!(sync_error_code(&error), "imap_sync_failed");
        for kind in [
            io::ErrorKind::TimedOut,
            io::ErrorKind::ConnectionRefused,
            io::ErrorKind::PermissionDenied,
        ] {
            assert_eq!(
                sync_error_code(&io::Error::new(kind, "local failure")),
                "imap_sync_failed"
            );
        }
    }
}
