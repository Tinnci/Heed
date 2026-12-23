use heed_core::{
    content, content_service, db::Database, error::CoreError, model::FixtureSnapshot, parse_worker,
};
use rusqlite::Connection;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("heed-content-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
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
fn fixture(db: &mut Database, mailbox: &str, body: Option<&str>) -> String {
    let snapshot:FixtureSnapshot=serde_json::from_value(json!({"account_id":"local-test","mailbox":mailbox,"uidvalidity":9,"uidnext":2,"complete":true,
        "entries":[{"uid":1,"internal_date":100,"sender":"sender@example.test","subject":"test","body":body,"flags":[]}]})).unwrap();
    db.sync_snapshot(&snapshot).unwrap();
    db.search_local(&serde_json::from_value(json!({"mailbox":mailbox})).unwrap())
        .unwrap()["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn cache(db: &mut Database, entry: &str, raw: &[u8], at: i64) {
    let remote = db.remote_entry_ref(entry, "local-test").unwrap().unwrap();
    db.cache_raw_source(entry, "local-test", &remote, raw, at)
        .unwrap();
}
fn raw() -> Vec<u8> {
    b"MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/html\r\n\r\n<b>hello</b><img src='https://example.invalid/pixel'>\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=../../notes.txt\r\nContent-Transfer-Encoding: base64\r\n\r\n5L2g5aW98J+Zgg==\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=report.pdf\r\n\r\n%PDF-unsupported\r\n--x--\r\n".to_vec()
}
fn code(error: &(dyn std::error::Error + 'static)) -> &'static str {
    error.downcast_ref::<CoreError>().unwrap().code()
}

#[test]
fn immutable_sources_deduplicate_and_reads_keep_unicode_and_byte_coordinates() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    let a = fixture(&mut db, "INBOX", None);
    let b = fixture(&mut db, "Archive", None);
    let bytes = raw();
    cache(&mut db, &a, &bytes, 1);
    cache(&mut db, &b, &bytes, 2);
    assert_eq!(db.index_jobs(20).unwrap().len(), 1);
    let claim = db.claim_index_job(3).unwrap().unwrap();
    let parsed = content::parse(&claim.raw).unwrap();
    assert!(db.finish_index_job(&claim, Ok(&parsed), 4).unwrap());
    assert!(
        !db.finish_index_job(&claim, Err("late duplicate"), 5)
            .unwrap()
    );
    let manifest = db.content_manifest(&a).unwrap();
    let other = db.content_manifest(&b).unwrap();
    assert_eq!(manifest["source_id"], other["source_id"]);
    assert_eq!(manifest["documents"], other["documents"]);
    let attachment = manifest["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["filename"] == "../../notes.txt")
        .unwrap();
    let document = manifest["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["kind"] == "attachment_text")
        .unwrap();
    let version = manifest["source_version"].as_i64();
    let text = db
        .read_document(&a, document["id"].as_str().unwrap(), 1, 1, version)
        .unwrap();
    assert_eq!(text["text"], "好");
    assert_eq!(text["next_offset"], 2);
    let bytes = db
        .read_attachment(&a, attachment["id"].as_str().unwrap(), 3, 4, version)
        .unwrap();
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(bytes["data"].as_str().unwrap())
            .unwrap(),
        "你好🙂".as_bytes()[3..7]
    );
    assert_eq!(
        code(
            &*db.read_document(&a, document["id"].as_str().unwrap(), usize::MAX, 1, version)
                .unwrap_err()
        ),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        db.content_index_status(None, None).unwrap()["unsupported_parts"],
        1
    );
    assert!(
        !db.get_message(&a)
            .unwrap()
            .unwrap()
            .summary
            .flags
            .contains(&"\\Seen".into())
    );
    drop(db);
    let connection = Connection::open(profile.db()).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM mime_sources", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM entry_sources", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(!profile.0.join("notes.txt").exists());
}

#[test]
fn replaced_sources_and_normalized_body_updates_fence_old_work() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    let entry = fixture(&mut db, "INBOX", None);
    let first = b"Content-Type: text/plain\r\n\r\nold";
    cache(&mut db, &entry, first, 1);
    let old_version = db.content_manifest(&entry).unwrap()["source_version"]
        .as_i64()
        .unwrap();
    let claim = db.claim_index_job(2).unwrap().unwrap();
    let old = content::parse(first).unwrap();
    cache(&mut db, &entry, b"Content-Type: text/plain\r\n\r\nnew", 3);
    assert!(!db.finish_index_job(&claim, Ok(&old), 4).unwrap());
    assert_eq!(
        code(&*db.publish_ingested_content(&entry, &old, 4).unwrap_err()),
        "CONTENT_CHANGED"
    );
    let new_claim = db.claim_index_job(5).unwrap().unwrap();
    let new = content::parse(&new_claim.raw).unwrap();
    db.finish_index_job(&new_claim, Ok(&new), 6).unwrap();
    assert_eq!(
        db.get_message(&entry).unwrap().unwrap().body.as_deref(),
        Some("new")
    );
    assert_eq!(
        code(
            &*db.read_document(&entry, &new.documents[0].id, 0, 1, Some(old_version))
                .unwrap_err()
        ),
        "CONTENT_CHANGED"
    );
    assert_eq!(
        fixture(&mut db, "INBOX", Some("fixture replaced body")),
        entry
    );
    assert_eq!(db.content_manifest(&entry).unwrap()["raw_cached"], false);
    assert_eq!(
        code(&*db.publish_ingested_content(&entry, &new, 7).unwrap_err()),
        "CONTENT_CHANGED"
    );
    // Reusing an already parsed source must still populate the newly attached entry.
    cache(&mut db, &entry, &new_claim.raw, 8);
    let claim = db.claim_index_job(9).unwrap().unwrap();
    db.finish_index_job(&claim, Ok(&new), 10).unwrap();
    assert_eq!(
        db.get_message(&entry).unwrap().unwrap().body.as_deref(),
        Some("new")
    );
}

#[test]
fn interrupted_jobs_have_new_leases_and_stop_after_three_crashes() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.db()).unwrap();
    let entry = fixture(&mut db, "INBOX", None);
    cache(&mut db, &entry, &raw(), 1);
    let first = db.claim_index_job(2).unwrap().unwrap();
    drop(db);
    let mut db = Database::open(&profile.db()).unwrap();
    assert_eq!(
        db.index_jobs(10).unwrap()[0].last_error.as_deref(),
        Some("process_interrupted")
    );
    let second = db.claim_index_job(3).unwrap().unwrap();
    assert_ne!(first.token, second.token);
    assert!(
        !db.finish_index_job(&first, Ok(&content::parse(&first.raw).unwrap()), 4)
            .unwrap()
    );
    drop(db);
    let mut db = Database::open(&profile.db()).unwrap();
    assert!(db.claim_index_job(5).unwrap().is_some());
    drop(db);
    let mut db = Database::open(&profile.db()).unwrap();
    assert!(db.claim_index_job(6).unwrap().is_none());
    assert_eq!(db.index_jobs(10).unwrap()[0].status, "failed");
    assert_eq!(db.index_jobs(10).unwrap()[0].attempts, 3);
    assert_eq!(db.content_manifest(&entry).unwrap()["raw_cached"], true);
}

#[test]
fn actual_parser_subprocess_reports_truncation_and_failures() {
    let executable = Path::new(env!("CARGO_BIN_EXE_heed-core"));
    let parsed = parse_worker::parse_isolated(executable, &raw(), Duration::from_secs(10)).unwrap();
    assert_eq!(parsed.attachments.len(), 2);
    let large = format!(
        "Content-Type: text/plain; charset=utf-8\r\n\r\n{}",
        "🙂".repeat(content::MAX_DOCUMENT_CHARS + 10)
    );
    let parsed =
        parse_worker::parse_isolated(executable, large.as_bytes(), Duration::from_secs(10))
            .unwrap();
    assert!(parsed.documents[0].truncated);
    assert_eq!(
        parsed.documents[0].total_chars,
        content::MAX_DOCUMENT_CHARS + 10
    );
    assert_eq!(
        parsed.documents[0].text.chars().count(),
        content::MAX_DOCUMENT_CHARS
    );
    assert_eq!(
        code(&*parse_worker::parse_isolated(executable, b"", Duration::from_secs(10)).unwrap_err()),
        "PARSE_FAILED"
    );
    let mut many = String::from("Content-Type: multipart/mixed; boundary=x\r\n\r\n");
    for _ in 0..513 {
        many.push_str("--x\r\nContent-Type: text/plain\r\n\r\nx\r\n");
    }
    many.push_str("--x--\r\n");
    assert_eq!(
        code(
            &*parse_worker::parse_isolated(executable, many.as_bytes(), Duration::from_secs(10))
                .unwrap_err()
        ),
        "CONTENT_TOO_LARGE"
    );
}

#[cfg(unix)]
fn script(profile: &Profile, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = profile.0.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}
#[test]
#[cfg(unix)]
fn parser_timeout_and_crash_preserve_raw_and_do_not_hold_database_lock() {
    let profile = Profile::new();
    let sleeper = script(&profile, "wait", "exec sleep 2");
    let crasher = script(&profile, "crash", "kill -KILL $$");
    let descendants = script(&profile, "descendants", "sleep 2 & wait");
    let oversized = script(&profile, "oversized", "exec head -c 67108865 /dev/zero");
    let started = Instant::now();
    assert_eq!(
        code(
            &*parse_worker::parse_isolated(&descendants, &raw(), Duration::from_millis(40))
                .unwrap_err()
        ),
        "PARSER_TIMEOUT"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        code(
            &*parse_worker::parse_isolated(&oversized, &raw(), Duration::from_secs(5)).unwrap_err()
        ),
        "CONTENT_TOO_LARGE"
    );
    let started = Instant::now();
    assert_eq!(
        code(
            &*parse_worker::parse_isolated(&sleeper, &raw(), Duration::from_millis(40))
                .unwrap_err()
        ),
        "PARSER_TIMEOUT"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        code(&*parse_worker::parse_isolated(&crasher, &raw(), Duration::from_secs(1)).unwrap_err()),
        "PARSER_CRASHED"
    );
    let mut database = Database::open(&profile.db()).unwrap();
    let entry = fixture(&mut database, "INBOX", None);
    cache(&mut database, &entry, &raw(), 1);
    let db = Arc::new(Mutex::new(database));
    let worker_db = Arc::clone(&db);
    let worker = std::thread::spawn(move || {
        content_service::run_jobs(&worker_db, &sleeper, &json!({"limit":1})).unwrap()
    });
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if db.lock().unwrap().index_jobs(1).unwrap()[0].status == "running" {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    assert!(db.lock().unwrap().get_message(&entry).unwrap().is_some());
    assert!(started.elapsed() < Duration::from_millis(100));
    assert_eq!(worker.join().unwrap()["failed"], 1);
    let db = db.lock().unwrap();
    assert_eq!(
        db.index_jobs(1).unwrap()[0].last_error.as_deref(),
        Some("PARSE_FAILED")
    );
    assert_eq!(db.content_manifest(&entry).unwrap()["raw_cached"], true);
}

#[test]
fn agent_content_commands_use_real_binary_and_published_schemas() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/test-content-cli.py");
    let output = std::process::Command::new("python3")
        .arg(script)
        .arg("--core")
        .arg(env!("CARGO_BIN_EXE_heed-core"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
