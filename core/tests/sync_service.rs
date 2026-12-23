use heed_core::{
    db::Database,
    execution::{ExecutionError, RemoteError, Result},
    model::{FixtureEntry, FixtureSnapshot},
    remote_work::RemoteControl,
    sync_service::{
        self, MailboxObservation, MailboxRemote, MailboxScope, MailboxSession, SyncStore, UidRange,
    },
    sync_store::SharedSyncStore,
};
use serde_json::json;
use std::{
    cell::Cell,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

struct Profile {
    db: Arc<Mutex<Database>>,
    _cleanup: Cleanup,
}
impl Profile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("heed-sync-port-{}.db", uuid::Uuid::new_v4()));
        let db = Arc::new(Mutex::new(Database::open(&path).unwrap()));
        Self {
            db,
            _cleanup: Cleanup(path),
        }
    }
    fn seed(&self) {
        let snapshot: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2501,"complete":true,"entries":(1..=150).map(|uid|json!({"uid":uid,"internal_date":uid,"sender":"s@example.test","subject":"before"})).collect::<Vec<_>>() })).unwrap();
        self.db.lock().unwrap().sync_snapshot(&snapshot).unwrap();
    }
}
struct Cleanup(std::path::PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", ".lock"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}
struct Remote<'a> {
    db: &'a Arc<Mutex<Database>>,
    fail_second_page: Cell<bool>,
    opens: Cell<usize>,
    validity: u32,
    ranges: std::cell::RefCell<Vec<Option<(u32, u32)>>>,
}
struct Session<'a>(&'a Remote<'a>);
impl MailboxRemote for Remote<'_> {
    fn open(&self) -> Result<impl MailboxSession> {
        assert!(self.db.try_lock().is_ok());
        self.opens.set(self.opens.get() + 1);
        Ok(Session(self))
    }
}
impl MailboxSession for Session<'_> {
    fn observation(&self) -> MailboxObservation {
        MailboxObservation {
            uidvalidity: self.0.validity,
            uidnext: Some(2501),
            highest_modseq: None,
        }
    }
    fn search(&mut self, range: Option<UidRange>) -> Result<Vec<u32>> {
        assert!(self.0.db.try_lock().is_ok());
        self.0
            .ranges
            .borrow_mut()
            .push(range.map(|r| (r.first, r.last)));
        Ok((1..=120)
            .filter(|uid| range.is_none_or(|r| r.first <= *uid && *uid <= r.last))
            .collect())
    }
    fn headers(&mut self, uids: &[u32]) -> Result<Vec<FixtureEntry>> {
        assert!(self.0.db.try_lock().is_ok());
        if uids[0] == 101 && self.0.fail_second_page.replace(false) {
            return Err(ExecutionError::Remote(RemoteError::Protocol));
        }
        Ok(uids
            .iter()
            .map(|uid| FixtureEntry {
                uid: u64::from(*uid),
                internal_date: i64::from(*uid),
                sender: "s@example.test".into(),
                subject: "after".into(),
                rfc_message_id: None,
                in_reply_to: None,
                references_json: None,
                flags: vec![],
                body: None,
            })
            .collect())
    }
    fn flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Vec<String>)>> {
        assert!(self.0.db.try_lock().is_ok());
        if uids[0] == 101 && self.0.fail_second_page.replace(false) {
            return Err(ExecutionError::Remote(RemoteError::Protocol));
        }
        Ok(uids.iter().map(|uid| (*uid, vec![])).collect())
    }
    fn close(&mut self) {}
}
fn scope() -> MailboxScope<'static> {
    MailboxScope {
        account: "a",
        mailbox: "INBOX",
    }
}
#[test]
fn partial_historical_page_cannot_delete_or_advance_cursor_but_retry_can() {
    let profile = Profile::new();
    profile.seed();
    let control = RemoteControl::new(Duration::from_secs(10));
    let store = SharedSyncStore {
        database: &profile.db,
        control: &control,
    };
    let remote = Remote {
        db: &profile.db,
        fail_second_page: Cell::new(true),
        opens: Cell::new(0),
        validity: 1,
        ranges: Default::default(),
    };
    assert!(sync_service::incremental(&store, &remote, scope()).is_err());
    let db = profile.db.lock().unwrap();
    assert_eq!(
        db.mailbox_sync_state("a", "INBOX")
            .unwrap()
            .unwrap()
            .history_cursor_uid,
        1
    );
    assert_eq!(db.list_messages(None, 100).unwrap().items.len(), 100);
    assert!(db.search("before", 100).unwrap().len() >= 30);
    drop(db);
    let report = sync_service::incremental(&store, &remote, scope()).unwrap();
    assert_eq!(report.deactivated, 30);
    assert_eq!(
        profile
            .db
            .lock()
            .unwrap()
            .mailbox_sync_state("a", "INBOX")
            .unwrap()
            .unwrap()
            .history_cursor_uid,
        201
    );
    assert_eq!(
        *remote.ranges.borrow(),
        vec![
            Some((2301, 2500)),
            Some((1, 200)),
            Some((2301, 2500)),
            Some((1, 200))
        ]
    );
}
#[test]
fn changed_epoch_syncs_newest_window_first_when_mailbox_exceeds_window() {
    let profile = Profile::new();
    profile.seed();
    let control = RemoteControl::new(Duration::from_secs(10));
    let store = SharedSyncStore {
        database: &profile.db,
        control: &control,
    };
    let remote = Remote {
        db: &profile.db,
        fail_second_page: Cell::new(false),
        opens: Cell::new(0),
        validity: 2,
        ranges: Default::default(),
    };
    let report = sync_service::incremental(&store, &remote, scope()).unwrap();
    assert!(report.uidvalidity_reset);
    assert_eq!(report.inserted, 0);
    assert_eq!(remote.opens.get(), 1);
    assert_eq!(*remote.ranges.borrow(), vec![Some((2301, 2500))]);
    let state = profile
        .db
        .lock()
        .unwrap()
        .mailbox_sync_state("a", "INBOX")
        .unwrap()
        .unwrap();
    assert_eq!(state.uidvalidity, 2);
    assert_eq!(state.history_cursor_uid, 1);
}

#[test]
fn large_missing_state_mailbox_syncs_newest_window_first_and_resumes_backfill() {
    let profile = Profile::new();
    let control = RemoteControl::new(Duration::from_secs(10));
    let store = SharedSyncStore {
        database: &profile.db,
        control: &control,
    };

    struct LargeRemote {
        ranges: std::cell::RefCell<Vec<Option<(u32, u32)>>>,
    }
    struct LargeSession<'a>(&'a LargeRemote);
    impl MailboxRemote for LargeRemote {
        fn open(&self) -> Result<impl MailboxSession> {
            Ok(LargeSession(self))
        }
    }
    impl MailboxSession for LargeSession<'_> {
        fn observation(&self) -> MailboxObservation {
            MailboxObservation {
                uidvalidity: 7,
                uidnext: Some(501),
                highest_modseq: None,
            }
        }
        fn search(&mut self, range: Option<UidRange>) -> Result<Vec<u32>> {
            self.0
                .ranges
                .borrow_mut()
                .push(range.map(|r| (r.first, r.last)));
            Ok((1..=500)
                .filter(|uid| range.is_none_or(|r| r.first <= *uid && *uid <= r.last))
                .collect())
        }
        fn headers(&mut self, uids: &[u32]) -> Result<Vec<FixtureEntry>> {
            Ok(uids
                .iter()
                .map(|uid| FixtureEntry {
                    uid: u64::from(*uid),
                    internal_date: i64::from(*uid),
                    sender: "s@example.test".into(),
                    subject: format!("msg-{uid}"),
                    rfc_message_id: None,
                    in_reply_to: None,
                    references_json: None,
                    flags: vec![],
                    body: None,
                })
                .collect())
        }
        fn flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Vec<String>)>> {
            Ok(uids.iter().map(|uid| (*uid, vec![])).collect())
        }
        fn close(&mut self) {}
    }

    let remote = LargeRemote {
        ranges: Default::default(),
    };
    let r1 = sync_service::incremental(&store, &remote, scope()).unwrap();
    assert_eq!(r1.inserted, 200);
    assert_eq!(*remote.ranges.borrow(), vec![Some((301, 500))]);

    let r2 = sync_service::incremental(&store, &remote, scope()).unwrap();
    assert_eq!(r2.inserted, 200);
    assert_eq!(
        *remote.ranges.borrow(),
        vec![Some((301, 500)), Some((301, 500)), Some((1, 200))]
    );

    let r3 = sync_service::incremental(&store, &remote, scope()).unwrap();
    assert_eq!(r3.inserted, 100);
    let state = profile
        .db
        .lock()
        .unwrap()
        .mailbox_sync_state("a", "INBOX")
        .unwrap()
        .unwrap();
    assert_eq!(state.uidvalidity, 7);
    assert_eq!(state.history_cursor_uid, 1);
    assert!(!remote.ranges.borrow().iter().any(Option::is_none));
}
#[test]
fn storage_rechecks_cancellation_after_waiting_for_the_profile_mutex() {
    let profile = Profile::new();
    let control = RemoteControl::new(Duration::from_secs(10));
    let guard = profile.db.lock().unwrap();
    let (started, ready) = mpsc::channel();
    let db = Arc::clone(&profile.db);
    let task = control.clone();
    let worker = std::thread::spawn(move || {
        task.check().unwrap();
        started.send(()).unwrap();
        SharedSyncStore {
            database: &db,
            control: &task,
        }
        .begin(
            scope(),
            MailboxObservation {
                uidvalidity: 1,
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .map(|_| ())
    });
    ready.recv_timeout(Duration::from_secs(2)).unwrap();
    control.cancel();
    drop(guard);
    assert!(matches!(
        worker.join().unwrap(),
        Err(ExecutionError::Remote(RemoteError::Cancelled))
    ));
    assert!(
        profile
            .db
            .lock()
            .unwrap()
            .mailbox_sync_state("a", "INBOX")
            .unwrap()
            .is_none()
    );
}

#[test]
fn cached_uids_fetch_flags_only_and_preserve_metadata() {
    let profile = Profile::new();
    profile.seed();
    let control = RemoteControl::new(Duration::from_secs(10));
    let store = SharedSyncStore {
        database: &profile.db,
        control: &control,
    };

    struct FlagTrackingRemote {
        header_uids: std::cell::RefCell<Vec<u32>>,
        flag_uids: std::cell::RefCell<Vec<u32>>,
    }
    struct FlagTrackingSession<'a>(&'a FlagTrackingRemote);
    impl MailboxRemote for FlagTrackingRemote {
        fn open(&self) -> Result<impl MailboxSession> {
            Ok(FlagTrackingSession(self))
        }
    }
    impl MailboxSession for FlagTrackingSession<'_> {
        fn observation(&self) -> MailboxObservation {
            MailboxObservation {
                uidvalidity: 1,
                uidnext: Some(152),
                highest_modseq: None,
            }
        }
        fn search(&mut self, range: Option<UidRange>) -> Result<Vec<u32>> {
            // Keep UIDs 1..=149, drop UID 150 (deletion), add new UID 151.
            Ok((1..=149)
                .chain(std::iter::once(151))
                .filter(|uid| range.is_none_or(|r| r.first <= *uid && *uid <= r.last))
                .collect())
        }
        fn headers(&mut self, uids: &[u32]) -> Result<Vec<FixtureEntry>> {
            self.0.header_uids.borrow_mut().extend_from_slice(uids);
            Ok(uids
                .iter()
                .map(|uid| FixtureEntry {
                    uid: u64::from(*uid),
                    internal_date: i64::from(*uid),
                    sender: "new@example.test".into(),
                    subject: "brand-new".into(),
                    rfc_message_id: None,
                    in_reply_to: None,
                    references_json: None,
                    flags: vec![],
                    body: None,
                })
                .collect())
        }
        fn flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Vec<String>)>> {
            self.0.flag_uids.borrow_mut().extend_from_slice(uids);
            Ok(uids
                .iter()
                .map(|uid| {
                    let flags = if *uid == 149 {
                        vec!["\\Seen".into()]
                    } else {
                        vec![]
                    };
                    (*uid, flags)
                })
                .collect())
        }
        fn close(&mut self) {}
    }

    let remote = FlagTrackingRemote {
        header_uids: Default::default(),
        flag_uids: Default::default(),
    };
    let report = sync_service::incremental(&store, &remote, scope()).unwrap();
    assert_eq!(report.inserted, 1);
    assert_eq!(report.updated, 1);
    assert_eq!(report.deactivated, 1);
    assert_eq!(*remote.header_uids.borrow(), vec![151]);
    assert!(!remote.flag_uids.borrow().contains(&151));
    assert!(remote.flag_uids.borrow().contains(&149));

    let db = profile.db.lock().unwrap();
    let msgs = db.list_messages(None, 5).unwrap().items;
    let uid_149 = msgs.iter().find(|m| m.uid == 149).unwrap();
    assert!(uid_149.flags.iter().any(|f| f == "\\Seen"));
    assert_eq!(uid_149.subject, "before");
    assert_eq!(uid_149.sender, "s@example.test");
    assert!(
        msgs.iter()
            .any(|m| m.uid == 151 && m.subject == "brand-new")
    );
}

#[test]
fn reappearing_deactivated_uid_is_restored_via_flags_page_without_metadata_loss() {
    let profile = Profile::new();
    profile.seed();
    let (token, _) = profile
        .db
        .lock()
        .unwrap()
        .begin_scan("a", "INBOX", 1, 151, None)
        .unwrap();
    // Deactivate UID 150 inside range 150..=150.
    let removed = profile
        .db
        .lock()
        .unwrap()
        .finish_scan_range(&token, 150, 150, None)
        .unwrap();
    assert_eq!(removed, 1);

    // Reappearing UID 150 is still returned by known_uids and restored via apply_scan_flags_page.
    let (token2, _) = profile
        .db
        .lock()
        .unwrap()
        .begin_scan("a", "INBOX", 1, 151, None)
        .unwrap();
    let known = profile
        .db
        .lock()
        .unwrap()
        .known_uids(&token2, 150, 150)
        .unwrap();
    assert_eq!(known, vec![150]);

    let report = profile
        .db
        .lock()
        .unwrap()
        .apply_scan_flags_page(&token2, &[(150, vec!["\\Flagged".into()])])
        .unwrap();
    assert_eq!(report.updated, 1);
    assert_eq!(report.inserted, 0);

    let still_missing = profile
        .db
        .lock()
        .unwrap()
        .finish_scan_range(&token2, 150, 150, None)
        .unwrap();
    assert_eq!(still_missing, 0);

    let db = profile.db.lock().unwrap();
    let msgs = db.list_messages(None, 5).unwrap().items;
    let uid_150 = msgs.iter().find(|m| m.uid == 150).unwrap();
    assert!(uid_150.flags.iter().any(|f| f == "\\Flagged"));
    assert_eq!(uid_150.subject, "before");
    assert_eq!(uid_150.sender, "s@example.test");
}

#[test]
fn schema18_conversation_threads_from_synced_headers_without_mime_sources() {
    use heed_core::conversation::list as list_conversations;

    let profile = Profile::new();
    let mut db = profile.db.lock().unwrap();
    let snapshot: FixtureSnapshot = serde_json::from_value(json!({
        "account_id": "a",
        "mailbox": "INBOX",
        "uidvalidity": 1,
        "uidnext": 3,
        "complete": true,
        "entries": [
            {
                "uid": 1,
                "internal_date": 100,
                "sender": "alice@example.test",
                "subject": "Weekly sync",
                "rfc_message_id": "<root@example.test>",
                "body": "first message"
            },
            {
                "uid": 2,
                "internal_date": 200,
                "sender": "bob@example.test",
                "subject": "Re: Weekly sync",
                "rfc_message_id": "<reply@example.test>",
                "in_reply_to": "<root@example.test>",
                "references_json": "[\"<root@example.test>\"]",
                "body": "second message"
            }
        ]
    }))
    .unwrap();
    db.sync_snapshot(&snapshot).unwrap();
    let out = list_conversations(&*db, &json!({"account_id": "a", "limit": 10})).unwrap();
    let items = out["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["member_count"], 2);
    assert_eq!(items[0]["coverage"]["cached_headers"], 1);
}

#[test]
fn backfill_candidates_select_missing_body_and_thread_headers_newest_first() {
    let profile = Profile::new();
    let mut db = profile.db.lock().unwrap();
    let snapshot: FixtureSnapshot = serde_json::from_value(json!({
        "account_id": "a",
        "mailbox": "INBOX",
        "uidvalidity": 1,
        "uidnext": 4,
        "complete": true,
        "entries": [
            {
                "uid": 1,
                "internal_date": 100,
                "sender": "alice@example.test",
                "subject": "old"
            },
            {
                "uid": 2,
                "internal_date": 200,
                "sender": "bob@example.test",
                "subject": "mid",
                "body": "has body"
            },
            {
                "uid": 3,
                "internal_date": 300,
                "sender": "carol@example.test",
                "subject": "new",
                "in_reply_to": "<root@example.test>"
            }
        ]
    }))
    .unwrap();
    db.sync_snapshot(&snapshot).unwrap();

    let (body_items, body_missing) = db.backfill_body_candidates("a", "INBOX", 10).unwrap();
    assert_eq!(body_missing, 2);
    assert_eq!(
        body_items.iter().map(|(_, r)| r.uid).collect::<Vec<_>>(),
        vec![3, 1]
    );

    let (hdr_items, hdr_missing) = db
        .backfill_header_candidates("a", "INBOX", Some(10))
        .unwrap();
    assert_eq!(hdr_missing, 2);
    assert_eq!(
        hdr_items.iter().map(|(_, r)| r.uid).collect::<Vec<_>>(),
        vec![2, 1]
    );
    let mid_id = &hdr_items[0].0;
    assert!(
        db.update_thread_headers(mid_id, Some("<root@example.test>"), None)
            .unwrap()
    );
    let (_, hdr_missing_after) = db
        .backfill_header_candidates("a", "INBOX", Some(10))
        .unwrap();
    assert_eq!(hdr_missing_after, 1);

    // Standalone root email marked with "[]" sentinel is never re-selected.
    let root_id = &hdr_items[1].0;
    assert!(db.update_thread_headers(root_id, None, Some("[]")).unwrap());
    let (hdr_final, hdr_missing_final) = db
        .backfill_header_candidates("a", "INBOX", Some(10))
        .unwrap();
    assert_eq!(hdr_missing_final, 0);
    assert!(hdr_final.is_empty());
}
