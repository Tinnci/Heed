use heed_core::{db::Database, error::CoreError};
use std::{process::Command, time::Duration};
use uuid::Uuid;

#[test]
fn published_binary_preserves_local_transactions_and_contracts() {
    let result = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scripts/test-local-application.py"
        ))
        .args(["--core", env!("CARGO_BIN_EXE_heed-core")])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn timed_out_snapshot_removes_reserved_partial_and_can_be_retried() {
    let root = std::env::temp_dir().join(format!("heed-snapshot-timeout-{}", Uuid::new_v4()));
    let db = Database::open(&root.join("mail.db")).unwrap();
    let error = db
        .profile_backup_plan()
        .unwrap()
        .run(Duration::from_nanos(1))
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<CoreError>().unwrap().code(),
        "LOCAL_TASK_TIMEOUT"
    );
    assert_eq!(std::fs::read_dir(root.join("backups")).unwrap().count(), 0);
    let backup = db
        .profile_backup_plan()
        .unwrap()
        .run(Duration::from_secs(10))
        .unwrap();
    assert!(backup.exists());
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn snapshot_preserves_content_provenance_jobs_and_vectors_byte_for_byte() {
    use heed_core::{
        content,
        embedding::{DIMENSION, Model, Segment},
        model::FixtureSnapshot,
    };
    use rusqlite::{Connection, types::Value as SqlValue};
    use serde_json::json;
    let root = std::env::temp_dir().join(format!("heed-derived-snapshot-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    let fixture: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":9,"uidnext":2,"complete":true,
        "entries":[{"uid":1,"internal_date":100,"sender":"local@example.test","subject":"snapshot"}]})).unwrap();
    db.sync_snapshot(&fixture).unwrap();
    let entry = db.list_messages(None, 1).unwrap().items[0].id.clone();
    let raw = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nbody text\r\n--x\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\nattachment text\r\n--x--\r\n";
    let reference = db.remote_entry_ref(&entry, "a").unwrap().unwrap();
    db.cache_raw_source(&entry, "a", &reference, raw, 1)
        .unwrap();
    db.publish_ingested_content(&entry, &content::parse(raw).unwrap(), 2)
        .unwrap();
    // Fixture vectors test storage preservation; no embedding quality claim.
    db.configure_model(
        &Model {
            model_id: "snapshot-fixture".into(),
            directory: "/nonexistent/offline-model".into(),
            identity: json!({"dimension":384}),
        },
        3,
    )
    .unwrap();
    let job = db.claim_embedding_job(4).unwrap().unwrap();
    let mut vector = vec![0.0; DIMENSION];
    vector[0] = 1.0;
    db.finish_embedding_job(
        &job,
        Ok(&[Segment {
            start: 0,
            end: job.text.chars().count(),
            vector,
        }]),
        5,
    )
    .unwrap();
    db.queue_set_seen("snapshot-seen", &entry, true, 6).unwrap();
    let claim = db.claim_seen_execution("a", "INBOX", 7).unwrap().unwrap();
    db.record_seen_execution("a", "INBOX", &claim, 8, Some("imap_login_rejected"))
        .unwrap();
    let backup = db.backup_profile().unwrap();
    let source = Connection::open(&path).unwrap();
    let snapshot = Connection::open(&backup).unwrap();
    fn rows(connection: &Connection, table: &str) -> Vec<Vec<SqlValue>> {
        let mut query = connection
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let columns = query.column_count();
        query
            .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    for table in [
        "mime_sources",
        "source_versions",
        "entry_sources",
        "mime_parts",
        "attachment_blobs",
        "attachments",
        "documents",
        "content_chunks",
        "content_index_state",
        "index_jobs",
        "embedding_models",
        "semantic_state",
        "embedding_jobs",
        "chunk_vectors",
        "seen_execution_attempts",
        "seen_execution_accounts",
    ] {
        let expected = rows(&source, table);
        assert!(!expected.is_empty(), "unexercised snapshot table: {table}");
        assert_eq!(expected, rows(&snapshot, table), "snapshot changed {table}");
    }
    drop(snapshot);
    drop(source);
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
