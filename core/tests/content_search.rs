use heed_core::{
    application::{LocalSearchParams, Result, SearchIdentity},
    content,
    content_search::{ContentSearchService, ContentSearchStore},
    db::Database,
    error::CoreError,
    model::FixtureSnapshot,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn profile() -> (Profile, Database) {
    let p = Profile(std::env::temp_dir().join(format!("heed-chunks-{}", Uuid::new_v4())));
    std::fs::create_dir(&p.0).unwrap();
    let db = Database::open(&p.0.join("mail.db")).unwrap();
    (p, db)
}
fn input(value: Value) -> LocalSearchParams {
    serde_json::from_value(value).unwrap()
}
fn sync(db: &mut Database, mailbox: &str, epoch: u64, empty: bool) -> String {
    let entries = if empty {
        json!([])
    } else {
        json!([{"uid":1,"internal_date":100,"sender":"ada@example.test","subject":"handbook","flags":[]}])
    };
    db.sync_snapshot(&serde_json::from_value::<FixtureSnapshot>(json!({"account_id":"work","mailbox":mailbox,"uidvalidity":epoch,"uidnext":2,"complete":true,"entries":entries})).unwrap()).unwrap();
    if empty {
        String::new()
    } else {
        db.search_local(&input(json!({"mailbox":mailbox}))).unwrap()["items"][0]["id"]
            .as_str()
            .unwrap()
            .into()
    }
}
fn publish(db: &mut Database, entry: &str, raw: &[u8]) {
    let remote = db.remote_entry_ref(entry, "work").unwrap().unwrap();
    db.cache_raw_source(entry, "work", &remote, raw, 1).unwrap();
    db.publish_ingested_content(entry, &content::parse(raw).unwrap(), 2)
        .unwrap();
}
fn search(db: &Database, value: Value) -> Value {
    ContentSearchService::new(db).search(&input(value)).unwrap()
}
fn error(db: &Database, value: Value) -> String {
    ContentSearchService::new(db)
        .search(&input(value))
        .unwrap_err()
        .downcast_ref::<CoreError>()
        .unwrap()
        .code()
        .into()
}

#[test]
fn attachment_hits_have_replayable_locators_scopes_and_effective_seen() {
    let (_p, mut db) = profile();
    let a = sync(&mut db, "INBOX", 9, false);
    let b = sync(&mut db, "Archive", 9, false);
    let raw=b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nUnrelated body.\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\nquasar handover in English.\r\n\xe4\xbd\xa0\xe5\xa5\xbd\xf0\x9f\x99\x82\r\n--x--\r\n";
    publish(&mut db, &a, raw);
    publish(&mut db, &b, raw);
    assert!(
        db.search_local(&input(json!({"query":"quasar"}))).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let results = search(&db, json!({"query":"quasar handover"}));
    assert_eq!(results["items"].as_array().unwrap().len(), 2);
    for hit in results["items"].as_array().unwrap() {
        assert_eq!(hit["kind"], "attachment_text");
        assert_eq!(hit["relevance"]["method"], "bm25");
        let locator = &hit["locator"];
        let document = db
            .read_document(
                hit["entry_id"].as_str().unwrap(),
                hit["document_id"].as_str().unwrap(),
                locator["start"].as_u64().unwrap() as usize,
                (locator["end"].as_u64().unwrap() - locator["start"].as_u64().unwrap()) as usize,
                hit["source_version"].as_i64(),
            )
            .unwrap();
        assert!(
            document["text"]
                .as_str()
                .unwrap()
                .contains("quasar handover")
        );
        assert_eq!(document["part_key"], hit["part_key"]);
    }
    assert_eq!(search(&db,json!({"query":"你好","mode":"substring","mailbox":"INBOX","sender":"ada@","since":100,"before":101}))["items"].as_array().unwrap().len(),1);
    assert!(
        search(&db, json!({"query":"quasar","account_id":"other"}))["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    db.queue_set_seen("local-seen", &a, true, 3).unwrap();
    let unread = search(&db, json!({"query":"quasar","unread":true}));
    assert_eq!(unread["items"].as_array().unwrap().len(), 1);
    assert_eq!(unread["items"][0]["entry_id"], b);
    sync(&mut db, "Archive", 9, true);
    assert_eq!(
        search(&db, json!({"query":"quasar"}))["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let replacement = sync(&mut db, "INBOX", 10, false);
    assert_ne!(replacement, a);
    assert!(
        search(&db, json!({"query":"quasar"}))["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn chunk_cursors_ignore_observation_but_track_content_and_cannot_cross_search_types() {
    let (_p, mut db) = profile();
    let entry = sync(&mut db, "INBOX", 9, false);
    let raw = format!(
        "Content-Type: text/plain; charset=utf-8\r\n\r\n{}",
        "needle line 你好🙂\n".repeat(200)
    );
    publish(&mut db, &entry, raw.as_bytes());
    let first = search(&db, json!({"query":"needle","limit":1}));
    let cursor = first["page"]["next_cursor"].as_str().unwrap();
    // Observations and priority feedback must not invalidate content search.
    db.record_interaction(&entry, "shown", 3).unwrap();
    db.record_interaction(&entry, "opened", 4).unwrap();
    db.record_interaction(&entry, "priority_up", 5).unwrap();
    // Repeat derivation is immutable: it must not invalidate pagination.
    publish(&mut db, &entry, raw.as_bytes());
    let second = search(&db, json!({"query":"needle","limit":2,"cursor":cursor}));
    assert_ne!(
        first["items"][0]["chunk_id"],
        second["items"][0]["chunk_id"]
    );
    assert_eq!(
        error(&db, json!({"query":"other","cursor":cursor})),
        "INVALID_ARGUMENT"
    );
    let mail = db.search_local(&input(json!({"limit":1}))).unwrap();
    assert!(mail["items"].as_array().unwrap().len() == 1);
    let crossed = db
        .search_local(&input(json!({"query":"needle","cursor":cursor})))
        .unwrap_err();
    assert_eq!(
        crossed.downcast_ref::<CoreError>().unwrap().code(),
        "INVALID_ARGUMENT"
    );
    let b = sync(&mut db, "Archive", 9, false);
    publish(
        &mut db,
        &b,
        b"Content-Type: text/plain\r\n\r\nnew needle corpus",
    );
    assert_eq!(
        error(&db, json!({"query":"needle","cursor":cursor})),
        "CURSOR_STALE"
    );
}

struct NoReads;
#[test]
fn oversized_search_metadata_is_rejected_before_repeated_projection_allocation() {
    let (p, mut db) = profile();
    let entry = sync(&mut db, "INBOX", 9, false);
    publish(
        &mut db,
        &entry,
        b"Content-Type: text/plain\r\n\r\nneedle body",
    );
    let connection = rusqlite::Connection::open(p.0.join("mail.db")).unwrap();
    connection
        .execute(
            "UPDATE mailbox_entries SET subject=?1 WHERE id=?2",
            rusqlite::params!["x".repeat(20000), entry],
        )
        .unwrap();
    assert_eq!(error(&db, json!({"query":"needle"})), "RESPONSE_TOO_LARGE");
    let chunk: String = connection
        .query_row("SELECT id FROM content_chunks LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let oversized = db.semantic_hit(&entry, &chunk).unwrap_err();
    assert_eq!(
        oversized.downcast_ref::<CoreError>().unwrap().code(),
        "RESPONSE_TOO_LARGE"
    );
    connection
        .execute(
            "UPDATE mailbox_entries SET subject='small' WHERE id=?1",
            [&entry],
        )
        .unwrap();
    assert_eq!(
        search(&db, json!({"query":"needle"}))["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
impl ContentSearchStore for NoReads {
    fn content_search_identity(&self) -> Result<(SearchIdentity, i64)> {
        panic!("invalid input reached storage")
    }
    fn content_hits(&self, _: &LocalSearchParams, _: usize) -> Result<Vec<Value>> {
        panic!("invalid input reached storage")
    }
    fn content_coverage(&self, _: Option<&str>, _: Option<&str>) -> Result<Value> {
        panic!("invalid input reached storage")
    }
}
#[test]
fn malformed_queries_are_rejected_before_storage() {
    for value in [
        json!({"query":"中".repeat(100)}),
        json!({"limit":0}),
        json!({"mode":"semantic"}),
        json!({"since":3,"before":2}),
        json!({"mailbox":"x".repeat(1025)}),
    ] {
        let result = ContentSearchService::new(&NoReads)
            .search(&input(value))
            .unwrap_err();
        assert_eq!(
            result.downcast_ref::<CoreError>().unwrap().code(),
            "INVALID_ARGUMENT"
        );
    }
}
