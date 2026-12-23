//! Fake generators prove orchestration and fences, never real-model quality.
use heed_core::{
    analysis_backend::{
        AnalysisClaim, AnalysisError, AnalysisEvidence, AnalysisManifest, AnalysisOutput,
        ENGINE_REVISION, MODEL_REVISION, MODEL_SHA256, TEMPLATE,
    },
    analysis_service::{self, AnalysisGenerator, AnalysisStore},
    content,
    content_ports::SharedContentStore,
    db::Database,
    error::CoreError,
    model::FixtureSnapshot,
    storage_lifecycle::{CleanupPolicy, StorageLifecycleStore},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool},
};
struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("heed-analysis-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> PathBuf {
        self.0.join("mail.db")
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn manifest() -> AnalysisManifest {
    AnalysisManifest {
        version: 1,
        engine_revision: ENGINE_REVISION.into(),
        engine_sha256: "a".repeat(64),
        model_revision: MODEL_REVISION.into(),
        model_sha256: MODEL_SHA256.into(),
        template: TEMPLATE.into(),
        context_tokens: 4096,
        output_tokens: 512,
        threads: 1,
        deadline_seconds: 30,
        max_output_bytes: 65536,
        memory_bytes: 2 * 1024 * 1024 * 1024,
    }
}
fn fixture(db: &mut Database, body: Option<&str>) -> String {
    let f:FixtureSnapshot=serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"s@example.test","subject":"analysis","body":body}]})).unwrap();
    db.sync_snapshot(&f).unwrap();
    db.list_messages(None, 1).unwrap().items.remove(0).id
}
fn seed(db: &mut Database) -> String {
    let id = fixture(db, None);
    let r = db.remote_entry_ref(&id, "a").unwrap().unwrap();
    db.cache_raw_source(
        &id,
        "a",
        &r,
        b"Content-Type: text/plain\r\n\r\nMeeting Friday. Bring the signed contract.",
        1,
    )
    .unwrap();
    let claim = db.claim_index_job(2).unwrap().unwrap();
    let parsed = content::parse(&claim.raw).unwrap();
    assert!(db.finish_index_job(&claim, Ok(&parsed), 3).unwrap());
    id
}
fn setup() -> (Profile, Arc<Mutex<Database>>, String) {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    let id = seed(&mut db);
    db.analysis_configure_model("/fixture", &manifest(), 4)
        .unwrap();
    (p, Arc::new(Mutex::new(db)), id)
}
fn request(id: &str) -> Value {
    json!({"request_id":uuid::Uuid::new_v4().to_string(),"entry_id":id})
}
fn submit(store: &SharedContentStore<'_>, id: &str) -> Value {
    analysis_service::analyze(store, &request(id), 5).unwrap()
}
fn code(e: Box<dyn std::error::Error>) -> String {
    e.downcast_ref::<CoreError>().unwrap().code().into()
}
struct Fake {
    id: String,
    bad: bool,
    db: Arc<Mutex<Database>>,
}
impl Fake {
    fn new(db: &Arc<Mutex<Database>>) -> Self {
        Self {
            id: analysis_service::model_identity(&manifest()),
            bad: false,
            db: db.clone(),
        }
    }
}
impl AnalysisGenerator for Fake {
    fn identity(&self) -> String {
        self.id.clone()
    }
    fn generate(
        &self,
        e: &[AnalysisEvidence],
        _: &AtomicBool,
    ) -> std::result::Result<AnalysisOutput, AnalysisError> {
        assert!(
            self.db.try_lock().is_ok(),
            "inference must run outside DB mutex"
        );
        Ok(AnalysisOutput {
            claims: vec![AnalysisClaim {
                text: "Meeting Friday.".into(),
                citations: vec![if self.bad {
                    "invented".into()
                } else {
                    e[0].id.clone()
                }],
            }],
        })
    }
}
fn run(store: &SharedContentStore<'_>, backend: &impl AnalysisGenerator) -> Value {
    analysis_service::run_next(store, backend, &AtomicBool::new(false), 6, false, &|_| {}).unwrap()
}

#[test]
fn cited_artifact_preserves_evidence_and_never_changes_mail_intent() {
    let (p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    let job = receipt["job_id"].as_str().unwrap();
    let seen_before = db
        .lock()
        .unwrap()
        .read_message(&serde_json::from_value(json!({"id":id})).unwrap())
        .unwrap()["flags"]
        .clone();
    assert_eq!(run(&store, &Fake::new(&db))["state"], "succeeded");
    let result = store.read_analysis_result(job).unwrap();
    assert_eq!(result["freshness"], "current");
    assert_eq!(
        result["output"]["claims"][0]["citations"][0],
        result["evidence"]["passages"][0]["id"]
    );
    assert_eq!(result["evidence"]["source_trust"], "untrusted");
    assert_eq!(
        db.lock()
            .unwrap()
            .read_message(&serde_json::from_value(json!({"id":id})).unwrap())
            .unwrap()["flags"],
        seen_before
    );
    let c = rusqlite::Connection::open(p.path()).unwrap();
    for table in ["operation_outbox", "submissions"] {
        assert_eq!(
            c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    assert_eq!(run(&store, &Fake::new(&db)), json!({"processed":false}));
}

#[test]
fn request_replay_keeps_original_receipt_after_source_change_and_conflicts_on_changed_payload() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let req = request(&id);
    let receipt = analysis_service::analyze(&store, &req, 5).unwrap();
    fixture(&mut db.lock().unwrap(), Some("replacement"));
    assert_eq!(analysis_service::analyze(&store, &req, 7).unwrap(), receipt);
    let mut changed = req.clone();
    changed["max_chars"] = json!(128);
    assert_eq!(
        code(analysis_service::analyze(&store, &changed, 7).unwrap_err()),
        "IDEMPOTENCY_CONFLICT"
    );
    assert_eq!(run(&store, &Fake::new(&db))["processed"], false);
    assert_eq!(
        store
            .get_analysis_job(receipt["job_id"].as_str().unwrap())
            .unwrap()["state"],
        "obsolete"
    );
}

#[test]
fn distinct_callers_have_distinct_jobs_and_bounded_queue() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let a = submit(&store, &id);
    let b = submit(&store, &id);
    assert_ne!(a["job_id"], b["job_id"]);
    assert_eq!(a["packet_id"], b["packet_id"]);
    for _ in 2..32 {
        submit(&store, &id);
    }
    assert_eq!(
        code(analysis_service::analyze(&store, &request(&id), 5).unwrap_err()),
        "CORE_BUSY"
    );
}

#[test]
fn cancellation_and_late_completion_cannot_publish() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    let claim = store
        .claim_analysis(&analysis_service::model_identity(&manifest()), 6, false)
        .unwrap()
        .unwrap();
    assert_eq!(
        code(store.claim_analysis(&claim.model_id, 6, false).unwrap_err()),
        "CORE_BUSY"
    );
    let cancelled = store.cancel_analysis_job(&claim.job_id, 7).unwrap();
    assert_eq!(cancelled["state"], "cancelled");
    let input = analysis_service::model_evidence(&claim.evidence).unwrap();
    let out = Fake::new(&db)
        .generate(&input, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        store.finish_analysis(&claim, Ok(&out), 8).unwrap()["accepted"],
        false
    );
    assert!(
        store
            .read_analysis_result(receipt["job_id"].as_str().unwrap())
            .unwrap()["output"]
            .is_null()
    );
}

#[test]
fn source_and_model_changes_fence_publication_and_hide_old_claims() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    run(&store, &Fake::new(&db));
    let job = receipt["job_id"].as_str().unwrap();
    let mut upgraded = manifest();
    upgraded.threads = 2;
    store
        .configure_analysis_model("/fixture", &upgraded, 7)
        .unwrap();
    let result = store.read_analysis_result(job).unwrap();
    assert_eq!(result["freshness"], "stale");
    assert!(result["output"].is_null());
    assert!(result["evidence"].is_null());
    store
        .configure_analysis_model("/fixture", &manifest(), 8)
        .unwrap();
    let next = submit(&store, &id);
    let claim = store
        .claim_analysis(&analysis_service::model_identity(&manifest()), 9, false)
        .unwrap()
        .unwrap();
    fixture(&mut db.lock().unwrap(), Some("new body"));
    let input = analysis_service::model_evidence(&claim.evidence).unwrap();
    let out = Fake::new(&db)
        .generate(&input, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        store.finish_analysis(&claim, Ok(&out), 10).unwrap()["state"],
        "obsolete"
    );
    assert!(
        store
            .read_analysis_result(next["job_id"].as_str().unwrap())
            .unwrap()["output"]
            .is_null()
    );
}

#[test]
fn invalid_citations_fail_once_without_unbounded_retry() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    let mut fake = Fake::new(&db);
    fake.bad = true;
    assert_eq!(run(&store, &fake)["state"], "failed");
    let job = store
        .get_analysis_job(receipt["job_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(job["last_error"], "INVALID_ANALYSIS_OUTPUT");
    assert_eq!(job["attempts"], 1);
    assert_eq!(run(&store, &fake)["processed"], false);
}

#[test]
fn pause_gates_background_but_explicit_jobs_and_cancel_remain_available() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    db.lock()
        .unwrap()
        .set_background_indexing_paused(true)
        .unwrap();
    let result = analysis_service::run_next(
        &store,
        &Fake::new(&db),
        &AtomicBool::new(false),
        6,
        true,
        &|_| {},
    )
    .unwrap();
    assert_eq!(result["processed"], false);
    assert_eq!(run(&store, &Fake::new(&db))["state"], "succeeded");
    assert_eq!(
        store
            .get_analysis_job(receipt["job_id"].as_str().unwrap())
            .unwrap()["attempts"],
        1
    );
}

#[test]
fn cancel_in_claim_callback_gap_prevents_backend_execution() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    let result = analysis_service::run_next(
        &store,
        &Fake::new(&db),
        &AtomicBool::new(false),
        6,
        false,
        &|job| {
            store.cancel_analysis_job(job, 6).unwrap();
        },
    )
    .unwrap();
    assert_eq!(result["accepted"], false);
    assert_eq!(
        store
            .get_analysis_job(receipt["job_id"].as_str().unwrap())
            .unwrap()["state"],
        "cancelled"
    );
}

#[test]
fn interrupted_leases_recover_with_bounded_attempts_and_old_tokens_rejected() {
    let (p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    let claim = store
        .claim_analysis(&analysis_service::model_identity(&manifest()), 6, false)
        .unwrap()
        .unwrap();
    drop(db);
    let mut reopened = Database::open(&p.path()).unwrap();
    assert_eq!(
        reopened.analysis_job(&claim.job_id).unwrap()["state"],
        "queued"
    );
    assert_eq!(
        reopened
            .analysis_finish(&claim, Err("ANALYSIS_FAILED"), 7)
            .unwrap()["accepted"],
        false
    );
    for _ in 1..3 {
        reopened
            .analysis_claim(&claim.model_id, 8, false)
            .unwrap()
            .unwrap();
        drop(reopened);
        reopened = Database::open(&p.path()).unwrap();
    }
    let job = reopened
        .analysis_job(receipt["job_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(job["state"], "failed");
    assert_eq!(job["attempts"], 3);
    assert_eq!(job["last_error"], "ANALYSIS_INTERRUPTED");
}

#[test]
fn retained_analysis_protects_original_projections_from_cleanup_after_source_replacement() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    submit(&store, &id);
    run(&store, &Fake::new(&db));
    fixture(&mut db.lock().unwrap(), Some("replacement"));
    let policy: CleanupPolicy = serde_json::from_value(json!({"retention_days":1})).unwrap();
    assert_eq!(
        db.lock()
            .unwrap()
            .preview_cleanup(&policy, 1_000_000)
            .unwrap()
            .sources,
        0
    );
}

#[test]
fn missing_model_invalid_requests_and_model_races_are_typed() {
    let p = Profile::new();
    let mut raw = Database::open(&p.path()).unwrap();
    let id = seed(&mut raw);
    let db = Arc::new(Mutex::new(raw));
    let store = SharedContentStore(&db);
    assert_eq!(
        code(analysis_service::analyze(&store, &request(&id), 5).unwrap_err()),
        "MODEL_UNAVAILABLE"
    );
    assert_eq!(
        code(
            analysis_service::analyze(&store, &json!({"request_id":"bad","entry_id":id}), 5)
                .unwrap_err()
        ),
        "INVALID_ARGUMENT"
    );
    assert_eq!(code(analysis_service::analyze(&store,&json!({"request_id":uuid::Uuid::new_v4().to_string(),"entry_id":id,"unknown":true}),5).unwrap_err()),"INVALID_ARGUMENT");
    store
        .configure_analysis_model("/fixture", &manifest(), 4)
        .unwrap();
    let packet = heed_core::evidence::read(&store, &json!({"entry_id":id})).unwrap();
    assert_eq!(
        code(
            store
                .submit_analysis(
                    &uuid::Uuid::new_v4().to_string(),
                    "hash",
                    &packet,
                    "wrong-model",
                    5
                )
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
}

#[test]
fn replaced_backend_manifest_is_a_typed_failure_instead_of_a_stuck_queue() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    submit(&store, &id);
    let mut backend = Fake::new(&db);
    backend.id = "replacement-manifest".into();
    assert_eq!(
        code(
            analysis_service::run_next(
                &store,
                &backend,
                &AtomicBool::new(false),
                6,
                false,
                &|_| {}
            )
            .unwrap_err()
        ),
        "INVALID_MODEL"
    );
}

#[test]
fn obsolete_queue_does_not_block_new_source_admission() {
    let (_p, db, id) = setup();
    let store = SharedContentStore(&db);
    for _ in 0..32 {
        submit(&store, &id);
    }
    {
        let mut db = db.lock().unwrap();
        fixture(&mut db, Some("replacement"));
        let reference = db.remote_entry_ref(&id, "a").unwrap().unwrap();
        db.cache_raw_source(
            &id,
            "a",
            &reference,
            b"Content-Type: text/plain\r\n\r\nUpdated evidence.",
            10,
        )
        .unwrap();
        let claim = db.claim_index_job(11).unwrap().unwrap();
        let parsed = content::parse(&claim.raw).unwrap();
        db.finish_index_job(&claim, Ok(&parsed), 12).unwrap();
    }
    assert_eq!(submit(&store, &id)["state"], "queued");
}

#[test]
fn artifact_insert_failure_rolls_back_publication_and_preserves_recoverable_lease() {
    let (p, db, id) = setup();
    let store = SharedContentStore(&db);
    submit(&store, &id);
    let claim = store
        .claim_analysis(&analysis_service::model_identity(&manifest()), 6, false)
        .unwrap()
        .unwrap();
    let input = analysis_service::model_evidence(&claim.evidence).unwrap();
    let output = Fake::new(&db)
        .generate(&input, &AtomicBool::new(false))
        .unwrap();
    let c = rusqlite::Connection::open(p.path()).unwrap();
    c.execute_batch("CREATE TRIGGER fail_artifact BEFORE INSERT ON analysis_artifacts BEGIN SELECT RAISE(ABORT,'disk-full simulation'); END;").unwrap();
    assert!(store.finish_analysis(&claim, Ok(&output), 7).is_err());
    assert_eq!(
        store.get_analysis_job(&claim.job_id).unwrap()["state"],
        "running"
    );
    assert!(store.read_analysis_result(&claim.job_id).unwrap()["output"].is_null());
    c.execute_batch("DROP TRIGGER fail_artifact").unwrap();
    assert_eq!(
        store.finish_analysis(&claim, Ok(&output), 8).unwrap()["state"],
        "succeeded"
    );
    assert_eq!(
        c.query_row("SELECT count(*) FROM analysis_artifacts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn default_budgets_cover_selected_cached_scope_in_stored_evidence() {
    let (_p, db, id) = setup();
    {
        let mut db = db.lock().unwrap();
        let reference = db.remote_entry_ref(&id, "a").unwrap().unwrap();
        let raw = format!(
            "Content-Type: text/plain\r\n\r\n{}",
            "long evidence ".repeat(200)
        );
        db.cache_raw_source(&id, "a", &reference, raw.as_bytes(), 10)
            .unwrap();
        let claim = db.claim_index_job(11).unwrap().unwrap();
        let parsed = content::parse(&claim.raw).unwrap();
        db.finish_index_job(&claim, Ok(&parsed), 12).unwrap();
    }
    let store = SharedContentStore(&db);
    submit(&store, &id);
    let claim = store
        .claim_analysis(&analysis_service::model_identity(&manifest()), 13, false)
        .unwrap()
        .unwrap();
    assert_eq!(claim.evidence["budgets"]["max_chars"], 24_000);
    assert_eq!(claim.evidence["budgets"]["max_passages"], 16);
    assert_eq!(claim.evidence["coverage"]["selected_text_complete"], true);
    assert!(claim.evidence["omissions"].as_array().unwrap().is_empty());
}

#[test]
fn schema_thirteen_migration_preserves_mail_sources_queue_and_pause() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    let id = seed(&mut db);
    db.set_background_indexing_paused(true).unwrap();
    let before = db.content_manifest(&id).unwrap();
    let queued_before = db.index_jobs(100).unwrap().len();
    drop(db);
    let c = rusqlite::Connection::open(p.path()).unwrap();
    c.execute_batch("DROP TABLE analysis_artifacts; DROP TABLE analysis_jobs; DROP TABLE analysis_state; DROP TABLE analysis_models; PRAGMA user_version=13;").unwrap();
    drop(c);
    let migrated = Database::open(&p.path()).unwrap();
    assert!(migrated.background_indexing_paused().unwrap());
    assert_eq!(migrated.content_manifest(&id).unwrap(), before);
    assert_eq!(migrated.index_jobs(100).unwrap().len(), queued_before);
    assert!(migrated.analysis_model().unwrap().is_none());
    assert!(!migrated.background_analysis_pending().unwrap());
    let c = rusqlite::Connection::open(p.path()).unwrap();
    assert_eq!(
        c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        16
    );
}

#[test]
fn profile_identity_change_fences_results_and_claims() {
    let (p, db, id) = setup();
    let store = SharedContentStore(&db);
    let receipt = submit(&store, &id);
    run(&store, &Fake::new(&db));
    rusqlite::Connection::open(p.path())
        .unwrap()
        .execute(
            "UPDATE search_state SET profile_id='replacement-profile' WHERE id=1",
            [],
        )
        .unwrap();
    let result = store
        .read_analysis_result(receipt["job_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(result["freshness"], "stale");
    assert!(result["output"].is_null());
}
