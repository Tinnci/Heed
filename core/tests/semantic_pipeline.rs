use heed_core::{
    content,
    db::Database,
    embedding::{DIMENSION, Model, Segment},
    model::FixtureSnapshot,
};
use serde_json::json;
use std::path::PathBuf;
use uuid::Uuid;

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("heed-vector-{}.db", Uuid::new_v4())))
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", ".lock"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}
fn model(id: &str) -> Model {
    Model {
        model_id: id.into(),
        directory: "/nonexistent/offline/model".into(),
        identity: json!({"dimension":384}),
    }
}
fn seed(db: &mut Database, mailbox: &str, body: &str) -> String {
    let snapshot:FixtureSnapshot=serde_json::from_value(json!({"account_id":"test","mailbox":mailbox,"uidvalidity":9,"uidnext":2,"complete":true,
        "entries":[{"uid":1,"internal_date":100,"sender":"one@example.test","subject":"test","flags":[]}]})).unwrap();
    db.sync_snapshot(&snapshot).unwrap();
    let entry = db
        .search_local(&serde_json::from_value(json!({"mailbox":mailbox})).unwrap())
        .unwrap()["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let raw = format!("Content-Type: text/plain; charset=utf-8\r\n\r\n{body}");
    let remote = db.remote_entry_ref(&entry, "test").unwrap().unwrap();
    db.cache_raw_source(&entry, "test", &remote, raw.as_bytes(), 1)
        .unwrap();
    db.publish_ingested_content(&entry, &content::parse(raw.as_bytes()).unwrap(), 2)
        .unwrap();
    entry
}
fn vectors(text: &str) -> Vec<Segment> {
    let mut vector = vec![0.0; DIMENSION];
    vector[0] = 1.0;
    vec![Segment {
        start: 0,
        end: text.chars().count(),
        vector,
    }]
}

#[test]
fn leases_recover_and_publish_once_without_repeating_failed_jobs() {
    let p = Profile::new();
    let mut db = Database::open(&p.0).unwrap();
    seed(&mut db, "INBOX", "可恢复的正文");
    db.configure_model(&model("a"), 3).unwrap();
    let first = db.claim_embedding_job(4).unwrap().unwrap();
    drop(db);
    let mut db = Database::open(&p.0).unwrap();
    let second = db.claim_embedding_job(5).unwrap().unwrap();
    assert_eq!(first.id, second.id);
    assert_ne!(first.token, second.token);
    assert!(
        !db.finish_embedding_job(&first, Ok(&vectors(&first.text)), 6)
            .unwrap()
    );
    assert!(
        db.finish_embedding_job(&second, Ok(&vectors(&second.text)), 7)
            .unwrap()
    );
    let revision = db.semantic_revision().unwrap();
    assert!(
        !db.finish_embedding_job(&second, Ok(&vectors(&second.text)), 8)
            .unwrap()
    );
    assert_eq!(revision, db.semantic_revision().unwrap());
    assert_eq!(db.semantic_status().unwrap()["indexed_chunks"], 1);
    assert!(db.claim_embedding_job(9).unwrap().is_none());
    assert_eq!(
        db.content_index_status(None, None).unwrap()["semantic_indexed"],
        true
    );
    // A third process interruption terminates automatic recovery.
    db.configure_model(&model("b"), 10).unwrap();
    for _ in 0..3 {
        assert!(db.claim_embedding_job(11).unwrap().is_some());
        drop(db);
        db = Database::open(&p.0).unwrap();
    }
    assert!(db.claim_embedding_job(12).unwrap().is_none());
    assert_eq!(db.semantic_status().unwrap()["jobs"]["failed"], 1);
    let id = db
        .index_jobs(100)
        .unwrap()
        .into_iter()
        .find(|j| j.model_id.as_deref() == Some("b"))
        .unwrap()
        .id;
    assert_eq!(db.retry_embedding_job(&id).unwrap()["changed"], true);
    assert!(db.claim_embedding_job(13).unwrap().is_some());
}

#[test]
fn source_and_model_changes_fence_old_jobs_and_vectors_remain_separate() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.0).unwrap();
    let entry = seed(&mut db, "INBOX", "old content");
    db.configure_model(&model("a"), 3).unwrap();
    let old = db.claim_embedding_job(4).unwrap().unwrap();
    db.configure_model(&model("b"), 5).unwrap();
    assert!(
        !db.finish_embedding_job(&old, Ok(&vectors(&old.text)), 6)
            .unwrap()
    );
    let current = db.claim_embedding_job(7).unwrap().unwrap();
    let raw = b"Content-Type: text/plain\r\n\r\nnew content";
    let remote = db.remote_entry_ref(&entry, "test").unwrap().unwrap();
    db.cache_raw_source(&entry, "test", &remote, raw, 8)
        .unwrap();
    assert!(
        !db.finish_embedding_job(&current, Ok(&vectors(&current.text)), 9)
            .unwrap()
    );
    assert_eq!(db.semantic_status().unwrap()["indexed_chunks"], 0);
    db.publish_ingested_content(&entry, &content::parse(raw).unwrap(), 10)
        .unwrap();
    db.enqueue_embeddings(11).unwrap();
    let newest = db.claim_embedding_job(12).unwrap().unwrap();
    assert_eq!(newest.model_id, "b");
    assert_ne!(newest.chunk_id, current.chunk_id);
    assert!(
        db.finish_embedding_job(&newest, Ok(&vectors(&newest.text)), 13)
            .unwrap()
    );
    db.configure_model(&model("a"), 14).unwrap();
    assert_eq!(db.semantic_status().unwrap()["indexed_chunks"], 0);
}

#[test]
fn rejects_bad_vector_before_commit_and_filters_shared_source_refs() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.0).unwrap();
    let a = seed(&mut db, "INBOX", "same text");
    let b = seed(&mut db, "Archive", "same text");
    db.configure_model(&model("a"), 3).unwrap();
    let job = db.claim_embedding_job(4).unwrap().unwrap();
    let mut bad = vectors(&job.text);
    bad[0].vector[0] = f32::NAN;
    assert!(db.finish_embedding_job(&job, Ok(&bad), 5).is_err());
    assert_eq!(db.semantic_status().unwrap()["vectors"], 0);
    db.finish_embedding_job(&job, Ok(&vectors(&job.text)), 6)
        .unwrap();
    let params = serde_json::from_value(json!({"mailbox":"INBOX"})).unwrap();
    let rows = db.vector_page("a", 0, "", &params).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].entry_id, a);
    let all = db
        .vector_page("a", 0, "", &serde_json::from_value(json!({})).unwrap())
        .unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|r| r.entry_id == b));
    assert_eq!(
        db.vector_page(
            "a",
            all[0].id,
            &all[0].entry_id,
            &serde_json::from_value(json!({})).unwrap()
        )
        .unwrap()
        .len(),
        1
    );
    assert!(db.vector_page("b", 0, "", &params).unwrap().is_empty());
}

#[test]
fn busy_worker_does_not_claim_or_fail_a_pure_job() {
    use std::sync::{Arc, Mutex};
    let profile = Profile::new();
    let mut db = Database::open(&profile.0).unwrap();
    seed(&mut db, "INBOX", "queued work");
    db.configure_model(&model("a"), 3).unwrap();
    let db = Arc::new(Mutex::new(db));
    let engine = Mutex::new(heed_core::semantic_service::Engine::default());
    let _held = engine.lock().unwrap();
    let error = heed_core::content_service::run_jobs_with_embeddings(
        &db,
        std::path::Path::new(env!("CARGO_BIN_EXE_heed-core")),
        &json!({"limit":1}),
        &engine,
    )
    .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<heed_core::error::CoreError>()
            .unwrap()
            .code(),
        "CORE_BUSY"
    );
    let status = db.lock().unwrap().semantic_status().unwrap();
    assert_eq!(status["jobs"]["queued"], 1);
    assert!(status["jobs"]["running"].is_null());
    assert!(status["jobs"]["failed"].is_null());
}

#[cfg(feature = "local-embeddings")]
#[test]
#[ignore = "requires explicitly installed pinned weights; run with HEED_TEST_EMBED_MODEL_DIR"]
fn real_offline_worker_cross_language_and_complete_unicode_windows() {
    let directory =
        std::env::var_os("HEED_TEST_EMBED_MODEL_DIR").expect("model directory required");
    let m = Model::load(std::path::Path::new(&directory)).unwrap();
    let mut worker = heed_core::embedding::Worker::start(
        std::path::Path::new(env!("CARGO_BIN_EXE_heed-core")),
        &m,
    )
    .unwrap();
    let q = worker.embed("query", "如何更换登录密码").unwrap();
    let yes = worker
        .embed(
            "passage",
            "You can reset your account password using the security settings page.",
        )
        .unwrap();
    let no = worker
        .embed("passage", "Lunch is served at noon in the cafeteria.")
        .unwrap();
    let dot = |v: &[f32]| q[0].vector.iter().zip(v).map(|(a, b)| a * b).sum::<f32>();
    assert!(dot(&yes[0].vector) > dot(&no[0].vector) + 0.05);
    let text = "中文字符覆盖测试需要保留最后的一句话。"
        .repeat(60)
        .chars()
        .take(1000)
        .collect::<String>();
    let windows = worker.embed("passage", &text).unwrap();
    assert!(windows.len() > 1);
    assert_eq!(windows.last().unwrap().end, 1000);
    heed_core::embedding::validate_segments(&windows, 1000).unwrap();
    assert!(worker.embed("query", "").is_err());
    worker.embed("query", "another request").unwrap();
}

#[cfg(feature = "local-embeddings")]
#[test]
#[ignore = "requires explicitly installed pinned weights; run with HEED_TEST_EMBED_MODEL_DIR"]
fn real_semantic_service_filters_paginates_and_fences_cursor_revisions() {
    use heed_core::{content_service, semantic_service};
    use std::sync::{Arc, Mutex};
    let directory =
        std::env::var_os("HEED_TEST_EMBED_MODEL_DIR").expect("model directory required");
    let profile = Profile::new();
    let mut db = Database::open(&profile.0).unwrap();
    let a = seed(
        &mut db,
        "INBOX",
        "Reset your password in the account security settings.",
    );
    let b = seed(
        &mut db,
        "Archive",
        "Lunch is served at noon in the cafeteria.",
    );
    db.configure_model(&Model::load(std::path::Path::new(&directory)).unwrap(), 3)
        .unwrap();
    let db = Arc::new(Mutex::new(db));
    let engine = Mutex::new(semantic_service::Engine::default());
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_heed-core"));
    let built =
        content_service::run_jobs_with_embeddings(&db, binary, &json!({"limit":10}), &engine)
            .unwrap();
    assert_eq!(built["failed"], 0);
    assert_eq!(built["succeeded"], 2);
    let search = |v: &serde_json::Value| semantic_service::search(&db, &engine, binary, v);
    let first = search(&json!({"mode":"semantic","query":"如何更换登录密码","limit":1})).unwrap();
    assert_eq!(first["items"][0]["entry_id"], a);
    let cursor = first["page"]["next_cursor"].as_str().unwrap();
    let next =
        search(&json!({"mode":"semantic","query":"如何更换登录密码","limit":2,"cursor":cursor}))
            .unwrap();
    assert_ne!(next["items"][0]["entry_id"], a);
    assert_eq!(next["items"].as_array().unwrap().len(), 1);
    assert!(search(&json!({"mode":"hybrid","query":"如何更换登录密码","cursor":cursor})).is_err());
    let scoped =
        search(&json!({"mode":"hybrid","query":"如何更换登录密码","mailbox":"INBOX"})).unwrap();
    assert_eq!(scoped["items"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["items"][0]["entry_id"], a);
    // Replayed content does not invalidate the semantic cursor.
    db.lock().unwrap().enqueue_embeddings(4).unwrap();
    search(&json!({"mode":"semantic","query":"如何更换登录密码","cursor":cursor})).unwrap();
    seed(
        &mut db.lock().unwrap(),
        "INBOX",
        "The cached source was replaced.",
    );
    let stale =
        search(&json!({"mode":"semantic","query":"如何更换登录密码","cursor":cursor})).unwrap_err();
    assert_eq!(
        stale
            .downcast_ref::<heed_core::error::CoreError>()
            .unwrap()
            .code(),
        "CURSOR_STALE"
    );
    // Fairness survives separate limit=1 batches, as used by the shared owner.
    for (entry, text) in [
        (&a, "new first queued source"),
        (&b, "new second queued source"),
    ] {
        let mut guard = db.lock().unwrap();
        let remote = guard.remote_entry_ref(entry, "test").unwrap().unwrap();
        guard
            .cache_raw_source(
                entry,
                "test",
                &remote,
                format!("Content-Type: text/plain\r\n\r\n{text}").as_bytes(),
                5,
            )
            .unwrap();
    }
    let batch = || {
        content_service::run_jobs_with_embeddings(&db, binary, &json!({"limit":1}), &engine)
            .unwrap()
    };
    assert_eq!(batch()["succeeded"], 1);
    let pending_parse = || {
        db.lock()
            .unwrap()
            .index_jobs(100)
            .unwrap()
            .into_iter()
            .filter(|j| j.kind == "parse_mime" && j.status == "queued")
            .count()
    };
    assert_eq!(pending_parse(), 1);
    assert_eq!(batch()["succeeded"], 1);
    assert_eq!(
        pending_parse(),
        1,
        "embedding must run before the next parse-only batch"
    );
    let connection = rusqlite::Connection::open(&profile.0).unwrap();
    for table in ["operation_outbox", "submissions", "interaction_events"] {
        assert_eq!(
            connection
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
