use heed_core::{
    content,
    db::Database,
    error::CoreError,
    model::FixtureSnapshot,
    storage_lifecycle::{self, CleanupPolicy, StorageLifecycleStore},
};
use rusqlite::Connection;
use serde_json::json;
use std::{cell::Cell, path::PathBuf};
struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("heed-gc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> PathBuf {
        self.0.join("mail.db")
    }
    fn sql(&self) -> Connection {
        let c = Connection::open(self.path()).unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        c
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn fixture(db: &mut Database, mailbox: &str, body: Option<&str>) -> String {
    let fixture:FixtureSnapshot=serde_json::from_value(json!({"account_id":"a","mailbox":mailbox,"uidvalidity":1,"uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"s@example.test","subject":"gc","body":body}]})).unwrap();
    db.sync_snapshot(&fixture).unwrap();
    db.search_local(&serde_json::from_value(json!({"mailbox":mailbox})).unwrap())
        .unwrap()["items"][0]["id"]
        .as_str()
        .unwrap()
        .into()
}
const RAW:&[u8]=b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nbody evidence\r\n--x\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=note.txt\r\n\r\nattachment evidence\r\n--x--\r\n";
fn cache(db: &mut Database, id: &str) {
    let r = db.remote_entry_ref(id, "a").unwrap().unwrap();
    db.cache_raw_source(id, "a", &r, RAW, 1).unwrap();
}
fn parse(db: &mut Database) {
    let claim = db.claim_index_job(2).unwrap().unwrap();
    let parsed = content::parse(&claim.raw).unwrap();
    assert!(db.finish_index_job(&claim, Ok(&parsed), 3).unwrap());
}
fn policy() -> CleanupPolicy {
    serde_json::from_value(json!({"retention_days":1})).unwrap()
}
fn preview(db: &mut Database) -> heed_core::storage_lifecycle::CleanupPreview {
    db.preview_cleanup(&policy(), 1_000_000).unwrap()
}
fn count(p: &Profile, table: &str) -> i64 {
    p.sql()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
fn code(e: Box<dyn std::error::Error>) -> String {
    e.downcast_ref::<CoreError>().unwrap().code().into()
}
fn unreachable(db: &mut Database) {
    let id = fixture(db, "INBOX", None);
    cache(db, &id);
    parse(db);
    fixture(db, "INBOX", Some("replacement"));
}

#[test]
fn shared_and_inactive_references_protect_every_projection() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    let a = fixture(&mut db, "INBOX", None);
    let b = fixture(&mut db, "Archive", None);
    cache(&mut db, &a);
    cache(&mut db, &b);
    parse(&mut db);
    fixture(&mut db, "INBOX", Some("replacement"));
    assert_eq!(preview(&mut db).sources, 0);
    let empty:FixtureSnapshot=serde_json::from_value(json!({"account_id":"a","mailbox":"Archive","uidvalidity":1,"uidnext":2,"complete":true,"entries":[]})).unwrap();
    db.sync_snapshot(&empty).unwrap();
    assert_eq!(
        preview(&mut db).sources,
        0,
        "inactive references are conservative roots"
    );
    fixture(&mut db, "Archive", Some("replacement"));
    assert_eq!(preview(&mut db).sources, 1);
}

#[test]
fn apply_removes_only_derived_rows_and_raw_can_be_reindexed() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    // A configured model is retained, even if all of its unused vectors are collected.
    p.sql().execute_batch("INSERT INTO embedding_models VALUES('m','/fixture','{}'); UPDATE semantic_state SET model_id='m'; INSERT INTO chunk_vectors(chunk_id,model_id,start_char,end_char,dimension,vector) SELECT id,'m',start_char,end_char,384,zeroblob(1536) FROM content_chunks; INSERT INTO embedding_jobs(id,chunk_id,model_id,status,created_at,finished_at) SELECT 'job:'||id,id,'m','failed',1,3 FROM content_chunks;").unwrap();
    let old_raw = count(&p, "mime_sources");
    let old_blobs = count(&p, "attachment_blobs");
    let old_mail = count(&p, "mailbox_entries");
    let plan = preview(&mut db);
    assert_eq!(plan.sources, 1);
    assert!(plan.counts.vectors > 0);
    assert!(plan.counts.embedding_jobs > 0);
    let applied = db.apply_cleanup(&plan.preview_token, &|| false).unwrap();
    assert_eq!(applied.counts, plan.counts);
    for table in [
        "documents",
        "content_chunks",
        "chunk_vectors",
        "mime_parts",
        "attachments",
        "index_jobs",
        "embedding_jobs",
    ] {
        assert_eq!(count(&p, table), 0, "{table}");
    }
    assert_eq!(count(&p, "mime_sources"), old_raw);
    assert_eq!(count(&p, "attachment_blobs"), old_blobs);
    assert_eq!(count(&p, "mailbox_entries"), old_mail);
    assert_eq!(count(&p, "embedding_models"), 1);
    assert_eq!(
        code(
            db.apply_cleanup(&plan.preview_token, &|| false)
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
    let id = fixture(&mut db, "INBOX", Some("replacement"));
    cache(&mut db, &id);
    parse(&mut db);
    assert!(count(&p, "documents") > 0);
    assert_eq!(db.content_manifest(&id).unwrap()["raw_cached"], true);
}

#[test]
fn pending_parse_and_embedding_jobs_are_roots_but_terminal_jobs_are_collectible() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    let id = fixture(&mut db, "INBOX", None);
    cache(&mut db, &id);
    fixture(&mut db, "INBOX", Some("replacement"));
    assert_eq!(preview(&mut db).sources, 0);
    p.sql()
        .execute(
            "UPDATE index_jobs SET status='running',lease_token='lease'",
            [],
        )
        .unwrap();
    assert_eq!(preview(&mut db).sources, 0);
    p.sql()
        .execute("UPDATE index_jobs SET status='failed',finished_at=3", [])
        .unwrap();
    assert_eq!(preview(&mut db).sources, 1);
    // Restore reachability, publish a projection, and then detach it again.
    cache(&mut db, &id);
    db.retry_index_job(&db.index_jobs(1).unwrap()[0].id)
        .unwrap();
    parse(&mut db);
    fixture(&mut db, "INBOX", Some("detached again"));
    p.sql().execute_batch("INSERT INTO embedding_models VALUES('m','/fixture','{}'); INSERT INTO embedding_jobs(id,chunk_id,model_id,status,created_at) SELECT 'j:'||id,id,'m','queued',1 FROM content_chunks;").unwrap();
    assert_eq!(preview(&mut db).sources, 0);
    p.sql()
        .execute(
            "UPDATE embedding_jobs SET status='running',lease_token='lease'",
            [],
        )
        .unwrap();
    assert_eq!(preview(&mut db).sources, 0);
    p.sql()
        .execute(
            "UPDATE embedding_jobs SET status='obsolete',finished_at=3",
            [],
        )
        .unwrap();
    assert_eq!(preview(&mut db).sources, 1);
}

#[test]
fn stale_preview_refuses_new_references_and_other_profiles() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let plan = preview(&mut db);
    let other = Profile::new();
    let mut other_db = Database::open(&other.path()).unwrap();
    assert_eq!(
        code(
            other_db
                .apply_cleanup(&plan.preview_token, &|| false)
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
    let id = fixture(&mut db, "INBOX", Some("replacement"));
    cache(&mut db, &id);
    assert_eq!(
        code(
            db.apply_cleanup(&plan.preview_token, &|| false)
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
    assert!(count(&p, "documents") > 0);
}

#[test]
fn cancellation_and_sql_failure_roll_back_partial_deletion() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let documents = count(&p, "documents");
    let plan = preview(&mut db);
    let calls = Cell::new(0);
    let err = db
        .apply_cleanup(&plan.preview_token, &|| {
            calls.set(calls.get() + 1);
            calls.get() == 3
        })
        .unwrap_err();
    assert_eq!(code(err), "TASK_CANCELLED");
    assert_eq!(count(&p, "documents"), documents);
    assert!(count(&p, "index_jobs") > 0);
    p.sql().execute_batch("CREATE TRIGGER fail_gc BEFORE DELETE ON mime_parts BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
    let plan = preview(&mut db);
    assert!(db.apply_cleanup(&plan.preview_token, &|| false).is_err());
    assert_eq!(count(&p, "documents"), documents);
    assert!(count(&p, "index_jobs") > 0);
}

#[test]
fn budgets_age_and_invalid_requests_are_explicit() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let tiny: CleanupPolicy =
        serde_json::from_value(json!({"retention_days":1,"max_rows":1})).unwrap();
    let plan = db.preview_cleanup(&tiny, 1_000_000).unwrap();
    assert_eq!(plan.sources, 0);
    assert_eq!(plan.skipped_oversized_sources, 1);
    assert_eq!(db.preview_cleanup(&policy(), 10).unwrap().sources, 0);
    for params in [
        json!({"max_rows":5001}),
        json!({"retention_days":0}),
        json!({"unexpected":true}),
    ] {
        assert_eq!(
            code(storage_lifecycle::preview(&mut db, &params, 1_000_000).unwrap_err()),
            "INVALID_ARGUMENT"
        );
    }
    assert_eq!(
        code(db.apply_cleanup("invalid", &|| false).unwrap_err()),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        code(db.apply_cleanup(&"a".repeat(8193), &|| false).unwrap_err()),
        "INVALID_ARGUMENT"
    );
}

#[test]
fn sqlite_budget_interrupts_rolls_back_and_restores_connection_handler() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let before = count(&p, "documents");
    p.sql().execute_batch("CREATE TRIGGER slow_gc BEFORE DELETE ON mime_parts BEGIN
        SELECT sum(x) FROM (WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<100000000) SELECT x FROM n);
        END;").unwrap();
    let plan = preview(&mut db);
    let started = std::time::Instant::now();
    let error = db
        .apply_cleanup(&plan.preview_token, &|| false)
        .unwrap_err();
    assert_eq!(code(error), "LOCAL_TASK_TIMEOUT");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(count(&p, "documents"), before);
    p.sql().execute_batch("DROP TRIGGER slow_gc").unwrap();
    let next = preview(&mut db);
    assert_eq!(next.sources, 1);
    assert_eq!(
        db.apply_cleanup(&next.preview_token, &|| false)
            .unwrap()
            .sources,
        1
    );
}

#[test]
fn source_scan_cursor_bounds_work_without_hiding_later_candidates() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let mut external = p.sql();
    let tx = external.transaction().unwrap();
    for i in 0..101 {
        tx.execute(
            "INSERT INTO mime_sources(id,raw_mime,byte_len) VALUES(?1,x'',0)",
            [format!("{i:064}")],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let first = preview(&mut db);
    assert_eq!(first.scanned_sources, 100);
    assert!(first.scan_limit_reached);
    assert_eq!(first.sources, 0);
    let mut next_policy = policy();
    next_policy.after_source = first.next_source;
    let next = db.preview_cleanup(&next_policy, 1_000_000).unwrap();
    assert!(!next.scan_limit_reached);
    assert_eq!(next.sources, 1);
    assert_eq!(next.next_source, None);
}

#[test]
fn durable_preview_survives_exclusive_cli_process_reopen() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let plan = preview(&mut db);
    drop(db);
    let mut reopened = Database::open(&p.path()).unwrap();
    assert_eq!(
        reopened
            .apply_cleanup(&plan.preview_token, &|| false)
            .unwrap()
            .sources,
        1
    );
}

#[test]
fn pending_or_changed_terminal_jobs_invalidate_preview_without_content_revision_change() {
    let p = Profile::new();
    let mut db = Database::open(&p.path()).unwrap();
    unreachable(&mut db);
    let plan = preview(&mut db);
    p.sql()
        .execute("UPDATE index_jobs SET status='failed',finished_at=4", [])
        .unwrap();
    assert_eq!(
        code(
            db.apply_cleanup(&plan.preview_token, &|| false)
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
    let plan = preview(&mut db);
    p.sql()
        .execute("UPDATE index_jobs SET status='queued'", [])
        .unwrap();
    assert_eq!(
        code(
            db.apply_cleanup(&plan.preview_token, &|| false)
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
}
