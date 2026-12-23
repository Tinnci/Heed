//! Exercise application ports with real SQLite transactions and controlled remotes.
use heed_core::{
    db::Database,
    error::CoreError,
    execution::{ExecutionError, RemoteError, Result},
    local_application::{LocalService, PreparedLocal},
    model::{StoredSubmission, SubmissionRecord},
    remote_work::RemoteControl,
    sent_service::{
        self, AppendOutcome, SentCopyState, SentCopyStore, SentMatches, SentRemote, SentSession,
    },
    smtp_service::{
        self, SmtpOutcome, SmtpPreparation, SmtpRemote, SmtpSession, SmtpStore, SubmissionState,
    },
    submission_store::SharedSubmissionStore,
};
use serde_json::json;
use std::{
    cell::Cell,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Profile {
    db: Arc<Mutex<Database>>,
    _cleanup: Cleanup,
}
impl Profile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("heed-execution-{}.db", uuid::Uuid::new_v4()));
        let db = Arc::new(Mutex::new(Database::open(&path).unwrap()));
        let prepared = PreparedLocal::parse("prepare_submission", &json!({"command_id":"c", "account_id":"a", "from":"sender@example.test", "to":["to@example.test"], "subject":"frozen", "body":"immutable body"})).unwrap();
        LocalService::new(&mut *db.lock().unwrap())
            .execute_prepared(prepared)
            .unwrap();
        Self {
            db,
            _cleanup: Cleanup(path),
        }
    }
    fn receipt(&self) -> SubmissionRecord {
        self.db
            .lock()
            .unwrap()
            .get_submission("c")
            .unwrap()
            .unwrap()
    }
    fn accept(&self) {
        let record = self.receipt();
        let mut db = self.db.lock().unwrap();
        db.transition_submission(&record.id, "prepared", "outcome_unknown", None)
            .unwrap();
        db.transition_submission(&record.id, "outcome_unknown", "accepted", Some("250"))
            .unwrap();
    }
}
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", ".lock"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}
struct Store<'a> {
    db: &'a Arc<Mutex<Database>>,
    control: &'a RemoteControl,
    cancel_fence: bool,
    fail_fence: bool,
}
impl Store<'_> {
    fn adapter(&self) -> SharedSubmissionStore<'_> {
        SharedSubmissionStore(self.db, self.control)
    }
}
impl SmtpStore for Store<'_> {
    fn next(&self, a: &str) -> Result<Option<StoredSubmission>> {
        SmtpStore::next(&self.adapter(), a)
    }
    fn transition(
        &self,
        id: &str,
        old: SubmissionState,
        new: SubmissionState,
        code: Option<&str>,
    ) -> Result<()> {
        if new == SubmissionState::Unknown && self.fail_fence {
            return Err(CoreError::LocalStoreFailed.into());
        }
        SmtpStore::transition(&self.adapter(), id, old, new, code)?;
        if new == SubmissionState::Unknown && self.cancel_fence {
            self.control.cancel();
        }
        Ok(())
    }
    fn receipt(&self, c: &str) -> Result<SubmissionRecord> {
        SmtpStore::receipt(&self.adapter(), c)
    }
}
impl SentCopyStore for Store<'_> {
    fn next(&self, a: &str) -> Result<Option<StoredSubmission>> {
        SentCopyStore::next(&self.adapter(), a)
    }
    fn uncertain(&self, c: &str) -> Result<StoredSubmission> {
        SentCopyStore::uncertain(&self.adapter(), c)
    }
    fn transition(&self, id: &str, old: SentCopyState, new: SentCopyState) -> Result<()> {
        if new == SentCopyState::Unknown && self.fail_fence {
            return Err(CoreError::LocalStoreFailed.into());
        }
        SentCopyStore::transition(&self.adapter(), id, old, new)?;
        if new == SentCopyState::Unknown && self.cancel_fence {
            self.control.cancel();
        }
        Ok(())
    }
    fn receipt(&self, c: &str) -> Result<SubmissionRecord> {
        SentCopyStore::receipt(&self.adapter(), c)
    }
}
#[derive(Clone, Copy)]
enum Mode {
    LostReply,
    KnownReplyAfterCancel,
    CancelBeforeFence,
    RejectedBeforeFence,
    RejectedAfterFence,
}
struct Remote<'a> {
    db: &'a Arc<Mutex<Database>>,
    control: &'a RemoteControl,
    sends: &'a Cell<usize>,
    mode: Mode,
    matches: usize,
}
struct Session<'a>(&'a Remote<'a>);
impl SmtpRemote for Remote<'_> {
    fn open(&self) -> Result<impl SmtpSession> {
        assert!(self.db.try_lock().is_ok());
        Ok(Session(self))
    }
}
impl SmtpSession for Session<'_> {
    fn prepare(&mut self, _: &StoredSubmission) -> Result<SmtpPreparation> {
        assert!(self.0.db.try_lock().is_ok());
        if matches!(self.0.mode, Mode::CancelBeforeFence) {
            self.0.control.cancel();
        }
        Ok(if matches!(self.0.mode, Mode::RejectedBeforeFence) {
            SmtpPreparation::Rejected("550".into())
        } else {
            SmtpPreparation::Ready
        })
    }
    fn send(&mut self, raw: &[u8]) -> Result<SmtpOutcome> {
        let db = self
            .0
            .db
            .try_lock()
            .expect("network must not hold profile mutex");
        assert_eq!(
            db.get_submission("c").unwrap().unwrap().status,
            "outcome_unknown"
        );
        assert!(std::str::from_utf8(raw).unwrap().contains("immutable body"));
        drop(db);
        self.0.sends.set(self.0.sends.get() + 1);
        match self.0.mode {
            Mode::KnownReplyAfterCancel => {
                self.0.control.cancel();
                Ok(SmtpOutcome::Accepted("250".into()))
            }
            Mode::RejectedAfterFence => Ok(SmtpOutcome::Rejected("550".into())),
            _ => Err(ExecutionError::Remote(RemoteError::Transport)),
        }
    }
    fn close(&mut self) {}
}
impl SentRemote for Remote<'_> {
    fn open(&self) -> Result<impl SentSession> {
        assert!(self.db.try_lock().is_ok());
        Ok(Session(self))
    }
}
impl SentSession for Session<'_> {
    fn matching(&mut self, _: &StoredSubmission) -> Result<SentMatches> {
        assert!(self.0.db.try_lock().is_ok());
        if matches!(self.0.mode, Mode::CancelBeforeFence) {
            self.0.control.cancel();
        }
        Ok(SentMatches {
            matching: self.0.matches,
            candidates: self.0.matches,
        })
    }
    fn append(&mut self, _: &[u8]) -> Result<AppendOutcome> {
        let db = self
            .0
            .db
            .try_lock()
            .expect("APPEND must not hold profile mutex");
        assert_eq!(
            db.get_submission("c").unwrap().unwrap().sent_copy_status,
            "outcome_unknown"
        );
        drop(db);
        self.0.sends.set(self.0.sends.get() + 1);
        if matches!(self.0.mode, Mode::KnownReplyAfterCancel) {
            self.0.control.cancel();
            Ok(AppendOutcome::Saved)
        } else {
            Err(ExecutionError::Remote(RemoteError::Transport))
        }
    }
    fn close(&mut self) {}
}
fn control() -> RemoteControl {
    RemoteControl::new(Duration::from_secs(10))
}

#[test]
fn smtp_fences_lost_replies_and_preserves_known_results_after_cancellation() {
    for (mode, expected, count) in [
        (Mode::LostReply, "outcome_unknown", 1),
        (Mode::KnownReplyAfterCancel, "accepted", 1),
        (Mode::CancelBeforeFence, "prepared", 0),
        (Mode::RejectedBeforeFence, "pre_data_failed", 0),
        (Mode::RejectedAfterFence, "rejected", 1),
    ] {
        let profile = Profile::new();
        let control = control();
        let sends = Cell::new(0);
        let store = Store {
            db: &profile.db,
            control: &control,
            cancel_fence: false,
            fail_fence: false,
        };
        let remote = Remote {
            db: &profile.db,
            control: &control,
            sends: &sends,
            mode,
            matches: 0,
        };
        let result = smtp_service::flush_one(&store, &remote, "a", &control);
        assert_eq!(result.is_err(), expected == "prepared");
        assert_eq!(profile.receipt().status, expected);
        assert_eq!(sends.get(), count);
        if expected == "outcome_unknown" {
            let fresh = self::control();
            let store = SharedSubmissionStore(&profile.db, &fresh);
            assert!(
                smtp_service::flush_one(&store, &remote, "a", &fresh)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(sends.get(), 1);
        }
    }
}
#[test]
fn smtp_and_sent_never_write_bytes_if_the_durable_fence_fails_or_is_cancelled() {
    for smtp in [true, false] {
        for fail_fence in [false, true] {
            let profile = Profile::new();
            if !smtp {
                profile.accept();
            }
            let control = control();
            let sends = Cell::new(0);
            let store = Store {
                db: &profile.db,
                control: &control,
                cancel_fence: !fail_fence,
                fail_fence,
            };
            let remote = Remote {
                db: &profile.db,
                control: &control,
                sends: &sends,
                mode: Mode::LostReply,
                matches: 0,
            };
            if smtp {
                let result = smtp_service::flush_one(&store, &remote, "a", &control);
                assert_eq!(result.is_err(), fail_fence);
                assert_eq!(
                    profile.receipt().status,
                    if fail_fence {
                        "prepared"
                    } else {
                        "outcome_unknown"
                    }
                );
            } else {
                let result = sent_service::flush_one(&store, &remote, "a", &control);
                assert_eq!(result.is_err(), fail_fence);
                assert_eq!(
                    profile.receipt().sent_copy_status,
                    if fail_fence {
                        "not_started"
                    } else {
                        "outcome_unknown"
                    }
                );
            }
            assert_eq!(sends.get(), 0);
        }
    }
}
#[test]
fn sent_reconciliation_reads_only_and_requires_exact_unambiguous_match() {
    for matches in [0, 1, 2] {
        let profile = Profile::new();
        profile.accept();
        let control = control();
        let sends = Cell::new(0);
        let store = SharedSubmissionStore(&profile.db, &control);
        let lost = Remote {
            db: &profile.db,
            control: &control,
            sends: &sends,
            mode: Mode::LostReply,
            matches: 0,
        };
        assert_eq!(
            sent_service::flush_one(&store, &lost, "a", &control)
                .unwrap()
                .unwrap()
                .sent_copy_status,
            "outcome_unknown"
        );
        let remote = Remote { matches, ..lost };
        let record = sent_service::reconcile(&store, &remote, "a", "c", &control).unwrap();
        assert_eq!(
            record.sent_copy_status,
            match matches {
                0 => "outcome_unknown",
                1 => "saved",
                _ => "conflict",
            }
        );
        assert_eq!(sends.get(), 1);
        assert!(
            sent_service::flush_one(&store, &remote, "a", &control)
                .unwrap()
                .is_none()
        );
    }
}
#[test]
fn sent_known_append_success_survives_optional_logout_cancellation() {
    let profile = Profile::new();
    profile.accept();
    let control = control();
    let sends = Cell::new(0);
    let remote = Remote {
        db: &profile.db,
        control: &control,
        sends: &sends,
        mode: Mode::KnownReplyAfterCancel,
        matches: 0,
    };
    let record = sent_service::flush_one(
        &SharedSubmissionStore(&profile.db, &control),
        &remote,
        "a",
        &control,
    )
    .unwrap()
    .unwrap();
    assert_eq!(record.sent_copy_status, "saved");
    assert_eq!(sends.get(), 1);
}
#[test]
fn typed_errors_preserve_stable_codes_and_redact_server_text() {
    let control = control();
    let error = ExecutionError::remote(
        std::io::Error::other("PRIVATE_SERVER_TEXT").into(),
        &control,
    );
    assert!(matches!(
        error,
        ExecutionError::Remote(RemoteError::Transport)
    ));
    let response = heed_core::protocol::application_response(json!(1), Err(error.into()));
    assert_eq!(response["error"]["data"]["code"], "REMOTE_FAILED");
    assert_eq!(response["error"]["data"]["retryable"], false);
    assert!(!response.to_string().contains("PRIVATE_SERVER_TEXT"));
    for failure in [
        heed_core::remote_work::RemoteFailure::Cancelled,
        heed_core::remote_work::RemoteFailure::DeadlineExceeded,
        heed_core::remote_work::RemoteFailure::ResolverBusy,
    ] {
        let error = ExecutionError::from(failure);
        assert_eq!(
            heed_core::sync_error::sync_error_code(&error),
            failure.code()
        );
        assert_eq!(heed_core::remote_work::failure(&error), Some(failure));
    }
}

#[test]
fn submission_fences_recheck_cancellation_after_waiting_for_storage() {
    for smtp in [true, false] {
        let profile = Profile::new();
        if !smtp {
            profile.accept();
        }
        let control = control();
        let id = profile.receipt().id;
        let guard = profile.db.lock().unwrap();
        let db = Arc::clone(&profile.db);
        let task = control.clone();
        let (started, ready) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            task.check().unwrap();
            started.send(()).unwrap();
            let store = SharedSubmissionStore(&db, &task);
            if smtp {
                SmtpStore::transition(
                    &store,
                    &id,
                    SubmissionState::Prepared,
                    SubmissionState::Unknown,
                    None,
                )
            } else {
                SentCopyStore::transition(
                    &store,
                    &id,
                    SentCopyState::NotStarted,
                    SentCopyState::Unknown,
                )
            }
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        control.cancel();
        drop(guard);
        assert!(matches!(
            worker.join().unwrap(),
            Err(ExecutionError::Remote(RemoteError::Cancelled))
        ));
        let record = profile.receipt();
        assert_eq!(
            if smtp {
                record.status
            } else {
                record.sent_copy_status
            },
            if smtp { "prepared" } else { "not_started" }
        );
    }
}
#[test]
fn cancelling_sent_lookup_before_the_append_fence_keeps_not_started() {
    let profile = Profile::new();
    profile.accept();
    let control = control();
    let sends = Cell::new(0);
    let remote = Remote {
        db: &profile.db,
        control: &control,
        sends: &sends,
        mode: Mode::CancelBeforeFence,
        matches: 0,
    };
    assert!(
        sent_service::flush_one(
            &SharedSubmissionStore(&profile.db, &control),
            &remote,
            "a",
            &control
        )
        .is_err()
    );
    assert_eq!(profile.receipt().sent_copy_status, "not_started");
    assert_eq!(sends.get(), 0);
}
