//! Mailbox synchronization policy. Ports expose complete observations/transactions,
//! never a database handle, SQL, credentials or an IMAP client.
use crate::{
    execution::Result,
    model::{FixtureEntry, SyncReport},
};

pub struct ScanToken {
    pub(crate) mailbox_id: String,
    pub(crate) uidvalidity: i64,
    pub(crate) generation: i64,
}
pub struct MailboxSyncState {
    pub mailbox_id: String,
    pub uidvalidity: u64,
    pub history_cursor_uid: u32,
}
#[derive(Clone, Copy)]
pub struct MailboxScope<'a> {
    pub account: &'a str,
    pub mailbox: &'a str,
}
#[derive(Clone, Copy)]
pub struct MailboxObservation {
    pub uidvalidity: u32,
    pub uidnext: Option<u32>,
    pub highest_modseq: Option<u64>,
}
#[derive(Clone, Copy)]
pub struct UidRange {
    pub first: u32,
    pub last: u32,
    pub next_history_cursor: Option<u32>,
}

pub trait SyncStore {
    fn state(&self, scope: MailboxScope<'_>) -> Result<Option<MailboxSyncState>>;
    fn begin(
        &self,
        scope: MailboxScope<'_>,
        observation: MailboxObservation,
    ) -> Result<(ScanToken, SyncReport)>;
    fn commit_page(&self, token: &ScanToken, entries: &[FixtureEntry]) -> Result<SyncReport>;
    fn known_uids(&self, token: &ScanToken, range: UidRange) -> Result<Vec<u32>>;
    fn update_flags(&self, token: &ScanToken, updates: &[(u32, Vec<String>)])
    -> Result<SyncReport>;
    fn complete(&self, token: &ScanToken, range: Option<UidRange>) -> Result<usize>;
}
pub trait MailboxSession {
    fn observation(&self) -> MailboxObservation;
    /// Returns sorted, unique UIDs confined to the requested interval.
    fn search(&mut self, range: Option<UidRange>) -> Result<Vec<u32>>;
    /// Returns every requested UID exactly once, or fails the whole page.
    fn headers(&mut self, uids: &[u32]) -> Result<Vec<FixtureEntry>>;
    /// Returns `(uid, flags)` for existing UIDs so unchanged metadata is not re-fetched.
    fn flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Vec<String>)>>;
    fn close(&mut self);
}
pub trait MailboxRemote {
    fn open(&self) -> Result<impl MailboxSession>;
}

fn finish_result<T>(timer: crate::runtime_metrics::Timer, result: Result<T>) -> Result<T> {
    use crate::execution::{ExecutionError, RemoteError};
    use crate::runtime_metrics::Outcome;
    let outcome = match &result {
        Ok(_) => Outcome::Ok,
        Err(ExecutionError::Remote(RemoteError::DeadlineExceeded)) => Outcome::Timeout,
        Err(ExecutionError::Remote(RemoteError::Cancelled)) => Outcome::Cancelled,
        Err(_) => Outcome::Err,
    };
    timer.finish(outcome);
    result
}

pub fn scan(
    store: &impl SyncStore,
    remote: &impl MailboxRemote,
    scope: MailboxScope<'_>,
) -> Result<SyncReport> {
    let timer = crate::runtime_metrics::Timer::track("sync_scan_total");
    let result = (|| {
        let mut session = remote.open()?;
        let report = reconcile(store, &mut session, scope, None)?;
        session.close();
        Ok(report)
    })();
    finish_result(timer, result)
}
pub fn incremental(
    store: &impl SyncStore,
    remote: &impl MailboxRemote,
    scope: MailboxScope<'_>,
) -> Result<SyncReport> {
    let timer = crate::runtime_metrics::Timer::track("sync_incremental_total");
    let result = (|| {
        const WINDOW: u32 = 200;
        let mut session = remote.open()?;
        let observation = session.observation();
        let Some(uidnext) = observation.uidnext else {
            let report = reconcile(store, &mut session, scope, None)?;
            session.close();
            return Ok(report);
        };
        let state = store.state(scope)?;
        if state
            .as_ref()
            .is_none_or(|s| s.uidvalidity != u64::from(observation.uidvalidity))
        {
            let upper = uidnext.saturating_sub(1);
            let initial_range = (upper > WINDOW).then_some(UidRange {
                first: upper.saturating_sub(WINDOW - 1).max(1),
                last: upper,
                next_history_cursor: None,
            });
            let report = reconcile(store, &mut session, scope, initial_range)?;
            session.close();
            return Ok(report);
        }
        let state = state.expect("validated state");
        let upper = uidnext.saturating_sub(1);
        let mut total = SyncReport {
            mailbox_id: state.mailbox_id,
            inserted: 0,
            updated: 0,
            deactivated: 0,
            uidvalidity_reset: false,
        };
        if upper != 0 {
            let recent_start = upper.saturating_sub(WINDOW - 1).max(1);
            add(
                &mut total,
                reconcile(
                    store,
                    &mut session,
                    scope,
                    Some(UidRange {
                        first: recent_start,
                        last: upper,
                        next_history_cursor: None,
                    }),
                )?,
            );
            if recent_start > 1 {
                let old_end = recent_start - 1;
                let cursor = if state.history_cursor_uid > old_end {
                    1
                } else {
                    state.history_cursor_uid
                };
                let end = cursor.saturating_add(WINDOW - 1).min(old_end);
                add(
                    &mut total,
                    reconcile(
                        store,
                        &mut session,
                        scope,
                        Some(UidRange {
                            first: cursor,
                            last: end,
                            next_history_cursor: Some(if end == old_end { 1 } else { end + 1 }),
                        }),
                    )?,
                );
            }
        }
        session.close();
        Ok(total)
    })();
    finish_result(timer, result)
}
fn add(total: &mut SyncReport, page: SyncReport) {
    total.inserted += page.inserted;
    total.updated += page.updated;
    total.deactivated += page.deactivated;
}
fn reconcile(
    store: &impl SyncStore,
    session: &mut impl MailboxSession,
    scope: MailboxScope<'_>,
    range: Option<UidRange>,
) -> Result<SyncReport> {
    let uids = session.search(range)?;
    let (token, mut report) = store.begin(scope, session.observation())?;
    let (existing_uids, new_uids) = match (report.uidvalidity_reset, range) {
        (false, Some(r)) => {
            let known = store.known_uids(&token, r)?;
            let mut existing = Vec::new();
            let mut fresh = Vec::new();
            for &uid in &uids {
                if known.binary_search(&uid).is_ok() {
                    existing.push(uid);
                } else {
                    fresh.push(uid);
                }
            }
            (existing, fresh)
        }
        _ => (Vec::new(), uids),
    };
    // Fetch newest UID pages first while keeping each chunk sorted for binary_search.
    for page in new_uids.chunks(100).rev() {
        let timer = crate::runtime_metrics::Timer::track("sync_page_fetch");
        let entries = finish_result(timer, session.headers(page))?;
        add(&mut report, store.commit_page(&token, &entries)?);
    }
    for page in existing_uids.chunks(100).rev() {
        let timer = crate::runtime_metrics::Timer::track("sync_flags_fetch");
        let updates = finish_result(timer, session.flags(page))?;
        add(&mut report, store.update_flags(&token, &updates)?);
    }
    report.deactivated += store.complete(&token, range)?;
    Ok(report)
}
