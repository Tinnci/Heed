//! Bounded Seen execution. Remote I/O never holds the profile's database mutex.
//! A retry of an uncertain STORE is a read-only reconciliation, never a resend.
use crate::{
    application::Result,
    db::{Database, RemoteEntryRef},
    error::CoreError,
    imap_source::{ImapConfig, SetSeenOutcome, apply_set_seen, apply_set_seen_controlled},
    model::SetSeenOperation,
};
use serde::Serialize;
use std::{
    cell::Cell,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const MAX_BATCH_OPERATIONS: usize = 16;
pub const BATCH_WALL_TIME: Duration = Duration::from_secs(20);

pub struct SeenClaim {
    pub operation: SetSeenOperation,
    pub reference: Option<RemoteEntryRef>,
    pub retry_seconds: i64,
}

/// The store reserves a retry deadline durably before returning a claim. Only
/// the profile's single remote executor may claim work; this is not a work lease.
pub trait SeenStore {
    fn claim(&self, account: &str, mailbox: &str, now: i64) -> Result<Option<SeenClaim>>;
    fn before_store(&self, operation: &SetSeenOperation) -> Result<()>;
    fn finish(&self, claim: &SeenClaim, status: &str, flags: Option<&[String]>) -> Result<()>;
    fn record_result(
        &self,
        account: &str,
        mailbox: &str,
        claim: &SeenClaim,
        now: i64,
        error: Option<&str>,
    ) -> Result<()>;
}

pub trait SeenRemote {
    fn apply(
        &self,
        reference: &RemoteEntryRef,
        desired: bool,
        uncertain: bool,
        before_store: impl FnOnce() -> Result<()>,
    ) -> Result<SetSeenOutcome>;
}

pub struct ImapSeenRemote<'a> {
    pub config: &'a ImapConfig,
    pub password: &'a str,
    pub control: Option<&'a crate::remote_work::RemoteControl>,
}
impl SeenRemote for ImapSeenRemote<'_> {
    fn apply(
        &self,
        reference: &RemoteEntryRef,
        desired: bool,
        uncertain: bool,
        before_store: impl FnOnce() -> Result<()>,
    ) -> Result<SetSeenOutcome> {
        if let Some(control) = self.control {
            return apply_set_seen_controlled(
                self.config,
                self.password,
                reference,
                desired,
                uncertain,
                control,
                before_store,
            );
        }
        apply_set_seen(
            self.config,
            self.password,
            reference,
            desired,
            uncertain,
            before_store,
        )
    }
}

pub struct SharedSeenStore<'a>(pub &'a Arc<Mutex<Database>>);
impl SharedSeenStore<'_> {
    fn with_db<T>(&self, apply: impl FnOnce(&mut Database) -> Result<T>) -> Result<T> {
        let mut db = self.0.lock().map_err(|_| CoreError::LocalStoreFailed)?;
        apply(&mut db).map_err(crate::local_application::storage_error)
    }
}
impl SeenStore for SharedSeenStore<'_> {
    fn claim(&self, account: &str, mailbox: &str, now: i64) -> Result<Option<SeenClaim>> {
        self.with_db(|db| db.claim_seen_execution(account, mailbox, now))
    }
    fn before_store(&self, operation: &SetSeenOperation) -> Result<()> {
        self.with_db(|db| db.begin_set_seen_store(operation))
    }
    fn finish(&self, claim: &SeenClaim, status: &str, flags: Option<&[String]>) -> Result<()> {
        self.with_db(|db| {
            db.finish_set_seen(&claim.operation, status, claim.reference.as_ref(), flags)
        })
    }
    fn record_result(
        &self,
        account: &str,
        mailbox: &str,
        claim: &SeenClaim,
        now: i64,
        error: Option<&str>,
    ) -> Result<()> {
        self.with_db(|db| db.record_seen_execution(account, mailbox, claim, now, error))
    }
}

#[derive(Serialize)]
pub struct SeenReceipt {
    pub command_id: String,
    pub status: String,
}
#[derive(Default, Serialize)]
pub struct SeenBatch {
    pub operations: Vec<SeenReceipt>,
    pub yielded: bool,
}

pub fn run_batch(
    store: &impl SeenStore,
    remote: &impl SeenRemote,
    account: &str,
    mailbox: &str,
    now: impl Fn() -> i64,
    stopping: impl Fn() -> bool,
) -> Result<SeenBatch> {
    let started = Instant::now();
    let mut batch = SeenBatch::default();
    loop {
        if stopping()
            || batch.operations.len() >= MAX_BATCH_OPERATIONS
            || started.elapsed() >= BATCH_WALL_TIME
        {
            batch.yielded = true;
            return Ok(batch);
        }
        let Some(claim) = store.claim(account, mailbox, now())? else {
            return Ok(batch);
        };
        let operation = &claim.operation;
        let crossed_store = Cell::new(false);
        let store_failed = Cell::new(false);
        let result = match &claim.reference {
            None => Ok(SetSeenOutcome::Conflict),
            Some(reference) => remote.apply(
                reference,
                operation.desired_seen,
                operation.status == "outcome_unknown",
                || {
                    // The network adapter must call this before putting STORE on the wire.
                    // Refuse a second STORE even if a buggy adapter attempts one.
                    if operation.status != "pending" || crossed_store.get() {
                        store_failed.set(true);
                        return Err(CoreError::LocalStoreFailed.into());
                    }
                    if let Err(error) = store.before_store(operation) {
                        store_failed.set(true);
                        return Err(error);
                    }
                    crossed_store.set(true);
                    Ok(())
                },
            ),
        };
        let (status, flags, error) = match result {
            Ok(SetSeenOutcome::Confirmed(flags)) => ("remote_confirmed", Some(flags), None),
            Ok(SetSeenOutcome::Conflict) => ("conflict", None, None),
            Ok(SetSeenOutcome::OutcomeUnknown) => {
                ("outcome_unknown", None, Some("imap_seen_unknown"))
            }
            Err(error) => {
                if store_failed.get() {
                    return Err(error);
                }
                let code = if crate::sync_error::sync_error_code(error.as_ref())
                    == "imap_login_rejected"
                {
                    "imap_login_rejected"
                } else {
                    "imap_seen_failed"
                };
                let status = if crossed_store.get() {
                    "outcome_unknown"
                } else {
                    &operation.status
                };
                (
                    status,
                    None,
                    Some(if crossed_store.get() {
                        "imap_seen_unknown"
                    } else {
                        code
                    }),
                )
            }
        };
        // A pre-STORE transport failure leaves pending/unknown facts unchanged.
        // Each outcome/remote-flag update retains the original atomic transaction.
        if status != "pending"
            && (error.is_none() || crossed_store.get() || status != operation.status)
        {
            store.finish(&claim, status, flags.as_deref())?;
        }
        store.record_result(account, mailbox, &claim, now(), error)?;
        batch.operations.push(SeenReceipt {
            command_id: operation.command_id.clone(),
            status: status.into(),
        });
        // Authentication/account policy failures affect the whole account. A
        // durable account deadline prevents hammering it with every queued entry.
        if error == Some("imap_login_rejected") {
            return Ok(batch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::FixtureSnapshot, sync_error::SyncError};
    use serde_json::json;

    fn database() -> Arc<Mutex<Database>> {
        let mut db = Database::in_memory().unwrap();
        let fixture: FixtureSnapshot =
            serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX",
            "uidvalidity":1,"uidnext":4,"complete":true,"entries":[
                {"uid":1,"internal_date":1,"sender":"a@test.invalid","subject":"one"},
                {"uid":2,"internal_date":2,"sender":"a@test.invalid","subject":"two"},
                {"uid":3,"internal_date":3,"sender":"a@test.invalid","subject":"three"}]}))
            .unwrap();
        db.sync_snapshot(&fixture).unwrap();
        let mut entries = db.list_messages(None, 10).unwrap().items;
        entries.sort_by_key(|e| e.uid);
        for entry in entries {
            db.queue_set_seen(
                &format!("c{}", entry.uid),
                &entry.id,
                true,
                entry.uid as i64,
            )
            .unwrap();
        }
        Arc::new(Mutex::new(db))
    }
    struct Remote<'a> {
        database: &'a Arc<Mutex<Database>>,
        calls: Cell<usize>,
        stores: Cell<usize>,
        fail_after_store: bool,
        reject_login: bool,
    }
    impl SeenRemote for Remote<'_> {
        fn apply(
            &self,
            _: &RemoteEntryRef,
            _: bool,
            uncertain: bool,
            before_store: impl FnOnce() -> Result<()>,
        ) -> Result<SetSeenOutcome> {
            assert!(
                self.database.try_lock().is_ok(),
                "network must not hold database mutex"
            );
            self.calls.set(self.calls.get() + 1);
            if self.reject_login {
                return Err(SyncError::LoginRejected.into());
            }
            if uncertain {
                return Ok(SetSeenOutcome::Confirmed(vec!["\\Seen".into()]));
            }
            before_store()?;
            self.stores.set(self.stores.get() + 1);
            if self.fail_after_store {
                return Err(std::io::Error::other("lost network after STORE").into());
            }
            Ok(SetSeenOutcome::Confirmed(vec!["\\Seen".into()]))
        }
    }
    fn remote(db: &Arc<Mutex<Database>>) -> Remote<'_> {
        Remote {
            database: db,
            calls: Cell::new(0),
            stores: Cell::new(0),
            fail_after_store: false,
            reject_login: false,
        }
    }
    #[test]
    fn stopping_yields_between_operations_without_claiming_more_work() {
        let db = database();
        let remote = remote(&db);
        let batch = run_batch(
            &SharedSeenStore(&db),
            &remote,
            "a",
            "INBOX",
            || 100,
            || remote.calls.get() == 1,
        )
        .unwrap();
        assert!(batch.yielded);
        assert_eq!(batch.operations.len(), 1);
        let mut db = db.lock().unwrap();
        assert_eq!(
            db.get_operation("c1").unwrap().unwrap().status,
            "remote_confirmed"
        );
        let next = db.claim_seen_execution("a", "INBOX", 100).unwrap().unwrap();
        assert_eq!(next.operation.command_id, "c2");
    }
    #[test]
    fn unexpected_error_after_store_stays_unknown_and_only_reconciles() {
        let db = database();
        let mut remote = remote(&db);
        remote.fail_after_store = true;
        let batch = run_batch(
            &SharedSeenStore(&db),
            &remote,
            "a",
            "INBOX",
            || 100,
            || false,
        )
        .unwrap();
        assert_eq!(batch.operations.len(), 3);
        assert!(
            batch
                .operations
                .iter()
                .all(|o| o.status == "outcome_unknown")
        );
        assert_eq!(remote.stores.get(), 3);
        remote.fail_after_store = false;
        assert!(
            run_batch(
                &SharedSeenStore(&db),
                &remote,
                "a",
                "INBOX",
                || 109,
                || false
            )
            .unwrap()
            .operations
            .is_empty()
        );
        let batch = run_batch(
            &SharedSeenStore(&db),
            &remote,
            "a",
            "INBOX",
            || 110,
            || false,
        )
        .unwrap();
        assert!(
            batch
                .operations
                .iter()
                .all(|o| o.status == "remote_confirmed")
        );
        assert_eq!(
            remote.stores.get(),
            3,
            "uncertain intent must never issue another STORE"
        );
    }
    struct FailedBoundary<'a>(SharedSeenStore<'a>);
    impl SeenStore for FailedBoundary<'_> {
        fn claim(&self, a: &str, m: &str, n: i64) -> Result<Option<SeenClaim>> {
            self.0.claim(a, m, n)
        }
        fn before_store(&self, _: &SetSeenOperation) -> Result<()> {
            Err(CoreError::LocalStoreFailed.into())
        }
        fn finish(&self, c: &SeenClaim, s: &str, f: Option<&[String]>) -> Result<()> {
            self.0.finish(c, s, f)
        }
        fn record_result(
            &self,
            a: &str,
            m: &str,
            c: &SeenClaim,
            n: i64,
            e: Option<&str>,
        ) -> Result<()> {
            self.0.record_result(a, m, c, n, e)
        }
    }
    #[test]
    fn failed_uncertainty_commit_prevents_store_and_stops_executor() {
        let db = database();
        let remote = remote(&db);
        let error = run_batch(
            &FailedBoundary(SharedSeenStore(&db)),
            &remote,
            "a",
            "INBOX",
            || 100,
            || false,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.downcast_ref::<CoreError>().unwrap().code(),
            "LOCAL_STORE_FAILED"
        );
        assert_eq!(remote.calls.get(), 1);
        assert_eq!(remote.stores.get(), 0);
        assert_eq!(
            db.lock()
                .unwrap()
                .get_operation("c1")
                .unwrap()
                .unwrap()
                .status,
            "pending"
        );
    }
    #[test]
    fn account_login_cooldown_does_not_let_a_new_entry_bypass_it() {
        let db = database();
        let mut remote = remote(&db);
        remote.reject_login = true;
        run_batch(
            &SharedSeenStore(&db),
            &remote,
            "a",
            "INBOX",
            || 100,
            || false,
        )
        .unwrap();
        assert_eq!(remote.calls.get(), 1);
        assert_eq!(
            db.lock()
                .unwrap()
                .next_seen_execution_at("a", "INBOX")
                .unwrap(),
            Some(130)
        );
        run_batch(
            &SharedSeenStore(&db),
            &remote,
            "a",
            "INBOX",
            || 129,
            || false,
        )
        .unwrap();
        assert_eq!(remote.calls.get(), 1);
        remote.reject_login = false;
        let result = run_batch(
            &SharedSeenStore(&db),
            &remote,
            "a",
            "INBOX",
            || 130,
            || false,
        )
        .unwrap();
        assert_eq!(result.operations.len(), 3);
        assert!(
            result
                .operations
                .iter()
                .all(|o| o.status == "remote_confirmed")
        );
    }
}
