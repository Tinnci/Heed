//! SQLite adapters for complete synchronization transactions.
use crate::{
    db::Database,
    execution::{ExecutionError, Result},
    model::{FixtureEntry, SyncReport},
    remote_work::RemoteControl,
    sync_service::{
        MailboxObservation, MailboxScope, MailboxSyncState, ScanToken, SyncStore, UidRange,
    },
};
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
};

pub struct DirectSyncStore<'a> {
    pub database: RefCell<&'a mut Database>,
    pub control: &'a RemoteControl,
}
pub struct SharedSyncStore<'a> {
    pub database: &'a Arc<Mutex<Database>>,
    pub control: &'a RemoteControl,
}
trait Access {
    fn transaction<T>(
        &self,
        f: impl FnOnce(&mut Database) -> crate::application::Result<T>,
    ) -> Result<T>;
}
impl Access for DirectSyncStore<'_> {
    fn transaction<T>(
        &self,
        f: impl FnOnce(&mut Database) -> crate::application::Result<T>,
    ) -> Result<T> {
        let mut db = self.database.borrow_mut();
        self.control.check()?;
        f(&mut db).map_err(ExecutionError::storage)
    }
}
impl Access for SharedSyncStore<'_> {
    fn transaction<T>(
        &self,
        f: impl FnOnce(&mut Database) -> crate::application::Result<T>,
    ) -> Result<T> {
        let mut db = self
            .database
            .lock()
            .map_err(|_| crate::error::CoreError::LocalStoreFailed)?;
        // Recheck after acquiring the lock: a queued mutation must not outlive cancellation.
        self.control.check()?;
        f(&mut db).map_err(ExecutionError::storage)
    }
}
macro_rules! store {
    ($adapter:ty) => {
        impl SyncStore for $adapter {
            fn state(&self, s: MailboxScope<'_>) -> Result<Option<MailboxSyncState>> {
                self.transaction(|db| db.mailbox_sync_state(s.account, s.mailbox))
            }
            fn begin(
                &self,
                s: MailboxScope<'_>,
                o: MailboxObservation,
            ) -> Result<(ScanToken, SyncReport)> {
                self.transaction(|db| {
                    db.begin_scan(
                        s.account,
                        s.mailbox,
                        u64::from(o.uidvalidity),
                        o.uidnext.map_or(0, u64::from),
                        o.highest_modseq,
                    )
                })
            }
            fn commit_page(
                &self,
                token: &ScanToken,
                entries: &[FixtureEntry],
            ) -> Result<SyncReport> {
                self.transaction(|db| db.apply_scan_page(token, entries))
            }
            fn known_uids(&self, token: &ScanToken, range: UidRange) -> Result<Vec<u32>> {
                self.transaction(|db| db.known_uids(token, range.first, range.last))
            }
            fn update_flags(
                &self,
                token: &ScanToken,
                updates: &[(u32, Vec<String>)],
            ) -> Result<SyncReport> {
                self.transaction(|db| db.apply_scan_flags_page(token, updates))
            }
            fn complete(&self, token: &ScanToken, range: Option<UidRange>) -> Result<usize> {
                self.transaction(|db| match range {
                    None => db.finish_scan(token),
                    Some(r) => db.finish_scan_range(token, r.first, r.last, r.next_history_cursor),
                })
            }
        }
    };
}
store!(DirectSyncStore<'_>);
store!(SharedSyncStore<'_>);
