//! Complete SQLite operations for SMTP and Sent-copy services. Network I/O never
//! runs inside these adapters; shared callers release the profile mutex per call.
use crate::{
    db::Database,
    error::CoreError,
    execution::{ExecutionError, Result},
    model::{StoredSubmission, SubmissionRecord},
    sent_service::{SentCopyState, SentCopyStore},
    smtp_service::{SmtpStore, SubmissionState},
};
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
};
pub struct DirectSubmissionStore<'a>(
    pub RefCell<&'a mut Database>,
    pub &'a crate::remote_work::RemoteControl,
);
pub struct SharedSubmissionStore<'a>(
    pub &'a Arc<Mutex<Database>>,
    pub &'a crate::remote_work::RemoteControl,
);
trait Access {
    fn control(&self) -> &crate::remote_work::RemoteControl;
    fn transaction<T>(
        &self,
        f: impl FnOnce(&mut Database) -> crate::application::Result<T>,
    ) -> Result<T>;
}
impl Access for DirectSubmissionStore<'_> {
    fn control(&self) -> &crate::remote_work::RemoteControl {
        self.1
    }
    fn transaction<T>(
        &self,
        f: impl FnOnce(&mut Database) -> crate::application::Result<T>,
    ) -> Result<T> {
        f(&mut self.0.borrow_mut()).map_err(ExecutionError::storage)
    }
}
impl Access for SharedSubmissionStore<'_> {
    fn control(&self) -> &crate::remote_work::RemoteControl {
        self.1
    }
    fn transaction<T>(
        &self,
        f: impl FnOnce(&mut Database) -> crate::application::Result<T>,
    ) -> Result<T> {
        let mut db = self.0.lock().map_err(|_| CoreError::LocalStoreFailed)?;
        f(&mut db).map_err(ExecutionError::storage)
    }
}
macro_rules! stores {
    ($adapter:ty) => {
        impl SmtpStore for $adapter {
            fn next(&self, account: &str) -> Result<Option<StoredSubmission>> {
                self.transaction(|db| db.next_submission(account))
            }
            fn transition(
                &self,
                id: &str,
                expected: SubmissionState,
                next: SubmissionState,
                reply: Option<&str>,
            ) -> Result<()> {
                self.transaction(|db| {
                    if next == SubmissionState::Unknown {
                        self.control().check().map_err(|f| {
                            Box::new(ExecutionError::from(f)) as Box<dyn std::error::Error>
                        })?;
                    }
                    db.transition_submission(id, expected.as_str(), next.as_str(), reply)
                })
            }
            fn receipt(&self, command: &str) -> Result<SubmissionRecord> {
                self.transaction(|db| db.get_submission(command))?
                    .ok_or_else(|| CoreError::NotFound.into())
            }
        }
        impl SentCopyStore for $adapter {
            fn next(&self, account: &str) -> Result<Option<StoredSubmission>> {
                self.transaction(|db| db.next_sent_copy(account))
            }
            fn uncertain(&self, command: &str) -> Result<StoredSubmission> {
                self.transaction(|db| db.sent_copy_for_command(command))?
                    .ok_or_else(|| CoreError::NotFound.into())
            }
            fn transition(
                &self,
                id: &str,
                expected: SentCopyState,
                next: SentCopyState,
            ) -> Result<()> {
                self.transaction(|db| {
                    if next == SentCopyState::Unknown {
                        self.control().check().map_err(|f| {
                            Box::new(ExecutionError::from(f)) as Box<dyn std::error::Error>
                        })?;
                    }
                    db.transition_sent_copy(id, expected.as_str(), next.as_str())
                })
            }
            fn receipt(&self, command: &str) -> Result<SubmissionRecord> {
                self.transaction(|db| db.get_submission(command))?
                    .ok_or_else(|| CoreError::NotFound.into())
            }
        }
    };
}
stores!(DirectSubmissionStore<'_>);
stores!(SharedSubmissionStore<'_>);
