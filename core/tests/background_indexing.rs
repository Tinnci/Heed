//! Scheduling policy tests use synthetic profiles and the real parser child.
use heed_core::{
    content,
    content_ports::{BackgroundContentStore, DerivedStore, SharedContentStore},
    db::Database,
    embedding::{DIMENSION, Model, Segment},
    model::FixtureSnapshot,
    runtime::CoreRuntime,
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("heed-background-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn db(&self) -> PathBuf {
        self.0.join("mail.db")
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
const RAW: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\r\nbackground evidence";
fn seed(db: &mut Database) -> String {
    let fixture: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"s@example.test","subject":"background"}]})).unwrap();
    db.sync_snapshot(&fixture).unwrap();
    let id = db.list_messages(None, 1).unwrap().items.remove(0).id;
    let reference = db.remote_entry_ref(&id, "a").unwrap().unwrap();
    db.cache_raw_source(&id, "a", &reference, RAW, 1).unwrap();
    id
}
fn invoke(runtime: &CoreRuntime, method: &str, params: Value) -> Value {
    runtime.response(
        &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .unwrap(),
    )
}
fn runtime(profile: &Profile, background: bool) -> CoreRuntime {
    CoreRuntime::open(
        &profile.db(),
        None,
        background,
        env!("CARGO_BIN_EXE_heed-core").into(),
    )
    .unwrap()
}

#[test]
fn pause_preserves_queue_and_explicit_build_and_read_remain_available() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    let id = seed(&mut db);
    drop(db);
    let core = runtime(&profile, false);
    assert_eq!(
        invoke(&core, "get_background_indexing", json!({}))["result"],
        json!({"mode":"running","automatic_processing":false,"pause_behavior":"finish_current","explicit_runs_allowed":true})
    );
    for _ in 0..2 {
        assert_eq!(
            invoke(&core, "set_background_indexing", json!({"mode":"paused"}))["result"]["mode"],
            "paused"
        );
    }
    let jobs = invoke(&core, "get_index_jobs", json!({}));
    assert_eq!(jobs["result"]["items"][0]["status"], "queued");
    assert_eq!(jobs["result"]["items"][0]["attempts"], 0);
    assert_eq!(
        invoke(&core, "get_message", json!({"id":id}))["result"]["subject"],
        "background"
    );
    let built = invoke(&core, "run_index_jobs", json!({"limit":1}));
    assert_eq!(built["result"]["succeeded"], 1, "{built}");
    assert_eq!(
        invoke(&core, "get_message", json!({"id":id}))["result"]["body"],
        "background evidence"
    );
    assert_eq!(
        invoke(&core, "get_background_indexing", json!({}))["result"]["mode"],
        "paused"
    );
}

#[test]
fn pause_survives_recovery_and_resume_restarts_automatic_processing() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    let id = seed(&mut db);
    let interrupted = db.claim_index_job(2).unwrap().unwrap();
    db.set_background_indexing_paused(true).unwrap();
    drop(db);
    // Reopen recovers the lease without removing the persisted pause policy.
    let mut db = Database::open(&profile.db()).unwrap();
    assert!(db.background_indexing_paused().unwrap());
    assert!(
        !db.finish_index_job(&interrupted, Ok(&content::parse(RAW).unwrap()), 3)
            .unwrap()
    );
    assert_eq!(db.index_jobs(10).unwrap()[0].status, "queued");
    drop(db);
    let core = runtime(&profile, true);
    std::thread::sleep(Duration::from_millis(1200));
    let jobs = invoke(&core, "get_index_jobs", json!({}));
    assert_eq!(jobs["result"]["items"][0]["status"], "queued");
    assert_eq!(jobs["result"]["items"][0]["attempts"], 1);
    assert_eq!(
        invoke(&core, "get_background_indexing", json!({}))["result"]["automatic_processing"],
        true
    );
    assert_eq!(
        invoke(&core, "set_background_indexing", json!({"mode":"running"}))["result"]["mode"],
        "running"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let message = invoke(&core, "get_message", json!({"id":id}));
        if message["result"]["body"] == "background evidence" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "automatic processing did not resume: {message}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(core);
    assert!(
        !Database::open(&profile.db())
            .unwrap()
            .background_indexing_paused()
            .unwrap()
    );
}

#[test]
fn background_gate_blocks_both_job_classes_and_drains_existing_leases() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    seed(&mut db);
    let shared = Arc::new(Mutex::new(db));
    let background = BackgroundContentStore(SharedContentStore(&shared));
    let claim = background.claim_parse(2).unwrap().unwrap();
    shared
        .lock()
        .unwrap()
        .set_background_indexing_paused(true)
        .unwrap();
    assert!(background.claim_parse(3).unwrap().is_none());
    assert!(
        background
            .finish_parse(&claim, Ok(&content::parse(RAW).unwrap()), 4)
            .unwrap()
    );
    let model = Model {
        model_id: "synthetic".into(),
        directory: PathBuf::from("/unused"),
        identity: json!({}),
    };
    shared.lock().unwrap().configure_model(&model, 5).unwrap();
    assert!(background.claim_embedding(6).unwrap().is_none());
    // Explicit work bypasses the admission gate, and can finish while paused.
    let foreground = SharedContentStore(&shared);
    let claim = foreground.claim_embedding(7).unwrap().unwrap();
    let mut vector = vec![0.0; DIMENSION];
    vector[0] = 1.0;
    let segments = vec![Segment {
        start: 0,
        end: claim.text.chars().count(),
        vector,
    }];
    assert!(
        background
            .finish_embedding(&claim, Ok(&segments), 8)
            .unwrap()
    );
    assert_eq!(
        shared.lock().unwrap().semantic_status().unwrap()["vectors"],
        1
    );
    shared
        .lock()
        .unwrap()
        .set_background_indexing_paused(false)
        .unwrap();
    assert!(
        background.claim_embedding(9).unwrap().is_none(),
        "completed jobs must not repeat"
    );
}

#[test]
fn claim_waiting_on_policy_update_observes_pause_before_admission() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    seed(&mut db);
    let shared = Arc::new(Mutex::new(db));
    let mut locked = shared.lock().unwrap();
    let worker_db = Arc::clone(&shared);
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(()).unwrap();
        BackgroundContentStore(SharedContentStore(&worker_db))
            .claim_parse(2)
            .unwrap()
            .is_none()
    });
    rx.recv_timeout(Duration::from_secs(1)).unwrap();
    locked.set_background_indexing_paused(true).unwrap();
    drop(locked);
    assert!(worker.join().unwrap());
    let mut db = shared.lock().unwrap();
    assert_eq!(db.index_jobs(1).unwrap()[0].attempts, 0);
    db.set_background_indexing_paused(false).unwrap();
    drop(db);
    assert!(
        BackgroundContentStore(SharedContentStore(&shared))
            .claim_parse(3)
            .unwrap()
            .is_some()
    );
}

#[test]
fn cancellation_still_invalidates_leases_while_paused() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    seed(&mut db);
    let claim = db.claim_index_job(2).unwrap().unwrap();
    db.set_background_indexing_paused(true).unwrap();
    assert_eq!(db.cancel_index_jobs(3).unwrap()["cancelled"], 1);
    assert!(
        !db.finish_index_job(&claim, Ok(&content::parse(RAW).unwrap()), 4)
            .unwrap()
    );
    db.set_background_indexing_paused(false).unwrap();
    assert!(
        db.claim_index_job(5).unwrap().is_none(),
        "resume must not retry cancelled work"
    );
}

#[test]
fn invalid_policy_requests_do_not_change_persisted_state() {
    let profile = Profile::new();
    let core = runtime(&profile, false);
    for params in [
        json!({}),
        json!({"mode":"pause"}),
        json!({"mode":false}),
        json!({"mode":"paused","extra":1}),
        json!(null),
        json!([]),
    ] {
        let reply = invoke(&core, "set_background_indexing", params);
        assert_eq!(
            reply["error"]["data"]["code"], "INVALID_ARGUMENT",
            "{reply}"
        );
        assert_eq!(
            invoke(&core, "get_background_indexing", json!({}))["result"]["mode"],
            "running"
        );
    }
    assert_eq!(
        invoke(&core, "get_background_indexing", json!({"extra":1}))["error"]["data"]["code"],
        "INVALID_ARGUMENT"
    );
}

#[test]
fn schema_twelve_migration_preserves_mail_and_defaults_to_running() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    let id = seed(&mut db);
    drop(db);
    let connection = rusqlite::Connection::open(profile.db()).unwrap();
    connection
        .execute_batch("DROP TABLE background_indexing_state; PRAGMA user_version=12;")
        .unwrap();
    drop(connection);
    let db = Database::open(&profile.db()).unwrap();
    assert!(!db.background_indexing_paused().unwrap());
    assert_eq!(db.list_messages(None, 1).unwrap().items[0].id, id);
    assert_eq!(db.index_jobs(1).unwrap()[0].status, "queued");
    drop(db);
    let connection = rusqlite::Connection::open(profile.db()).unwrap();
    assert_eq!(
        connection
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        16
    );
}
