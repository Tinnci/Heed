use heed_core::{
    content,
    db::Database,
    evidence::{self, EvidenceDocument, EvidenceSnapshot, EvidenceStore},
    model::FixtureSnapshot,
    runtime::CoreRuntime,
};
use serde_json::{Value, json};
use std::{cell::RefCell, path::PathBuf};
struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("heed-evidence-{}", uuid::Uuid::new_v4()));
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
fn seed(db: &mut Database) -> String {
    let fixture:FixtureSnapshot=serde_json::from_value(json!({"account_id":"work","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"s@example.test","subject":"evidence"}]})).unwrap();
    db.sync_snapshot(&fixture).unwrap();
    db.list_messages(None, 1).unwrap().items.remove(0).id
}
fn ingest(db: &mut Database, id: &str, body: &str, attachment: &str) {
    let raw = format!(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=note.txt\r\n\r\n{attachment}\r\n--x\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=unknown.bin\r\n\r\nUNSUPPORTED\r\n--x--\r\n"
    );
    let reference = db.remote_entry_ref(id, "work").unwrap().unwrap();
    db.cache_raw_source(id, "work", &reference, raw.as_bytes(), 1)
        .unwrap();
    db.publish_ingested_content(id, &content::parse(raw.as_bytes()).unwrap(), 2)
        .unwrap();
}
fn ids(db: &Database, id: &str) -> Vec<String> {
    db.content_manifest(id).unwrap()["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().into())
        .collect()
}
fn error_code(result: heed_core::application::Result<Value>) -> String {
    result
        .unwrap_err()
        .downcast_ref::<heed_core::error::CoreError>()
        .unwrap()
        .code()
        .into()
}
#[test]
fn body_and_selected_attachment_are_complete_roundtrippable_and_deterministic() {
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    ingest(
        &mut db,
        &id,
        "你好🙂 current text\r\n> quoted\r\n-- \r\nsignature",
        "signed approval by Friday",
    );
    let args = json!({"entry_id":id,"attachment_ids":[ids(&db,&id)[0]]});
    let packet = evidence::read(&db, &args).unwrap();
    assert_eq!(packet, evidence::read(&db, &args).unwrap());
    assert_eq!(packet["coverage"]["selected_text_complete"], true);
    assert_eq!(packet["passages"].as_array().unwrap().len(), 2);
    for passage in packet["passages"].as_array().unwrap() {
        let start = passage["locator"]["start"].as_u64().unwrap() as usize;
        let end = passage["locator"]["end"].as_u64().unwrap() as usize;
        let doc = db
            .read_document(
                &id,
                passage["document_id"].as_str().unwrap(),
                start,
                end - start,
                packet["source_version"].as_i64(),
            )
            .unwrap();
        assert_eq!(passage["text"], doc["text"]);
        assert_eq!(
            passage["text_sha256"],
            content::digest(doc["text"].as_str().unwrap().as_bytes())
        );
    }
    let body = &packet["passages"][0];
    assert!(
        body["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "quoted_line")
    );
    assert!(
        body["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "signature_candidate")
    );
    assert_eq!(
        packet["coverage"]["extraction"]["state"], "partial",
        "unselected unsupported content is still visible in overall coverage"
    );
    let body_only = evidence::read(&db, &json!({"entry_id":id})).unwrap();
    assert_eq!(body_only["passages"].as_array().unwrap().len(), 1);
}
#[test]
fn budgets_yield_multiple_passages_without_silent_truncation() {
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    ingest(&mut db, &id, &"🙂".repeat(3500), &"验收".repeat(2000));
    let packet=evidence::read(&db,&json!({"entry_id":id,"attachment_ids":[ids(&db,&id)[0]],"max_chars":4000,"max_passages":3})).unwrap();
    assert_eq!(packet["coverage"]["selected_chars"], 4000);
    assert_eq!(packet["passages"].as_array().unwrap().len(), 3);
    assert_ne!(
        packet["passages"][0]["document_id"],
        packet["passages"][1]["document_id"]
    );
    assert_eq!(packet["coverage"]["selected_text_complete"], false);
    assert_eq!(packet["omissions"].as_array().unwrap().len(), 2);
    for passage in packet["passages"].as_array().unwrap() {
        assert!(passage["text"].as_str().unwrap().chars().count() <= 1500);
    }
    let small = evidence::read(
        &db,
        &json!({"entry_id":id,"attachment_ids":[ids(&db,&id)[0]],"max_documents":1}),
    )
    .unwrap();
    assert!(
        small["omissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["reason"] == "document_budget")
    );
}
#[test]
fn unavailable_attachment_and_missing_source_are_not_empty_success() {
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    let missing = evidence::read(&db, &json!({"entry_id":id})).unwrap();
    assert!(missing["source_id"].is_null());
    assert_eq!(missing["coverage"]["selected_text_complete"], false);
    ingest(&mut db, &id, "body", "attachment");
    let packet = evidence::read(
        &db,
        &json!({"entry_id":id,"include_body":false,"attachment_ids":[ids(&db,&id)[1]]}),
    )
    .unwrap();
    assert_eq!(packet["passages"], json!([]));
    assert_eq!(packet["omissions"][0]["reason"], "unavailable_text");
    assert_eq!(packet["omissions"][0]["extraction"], "unsupported");
}
#[test]
fn invalid_scope_versions_and_budget_are_rejected() {
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    ingest(&mut db, &id, "body", "attachment");
    let attachment = ids(&db, &id)[0].clone();
    for args in [
        json!({"entry_id":id,"max_chars":24001}),
        json!({"entry_id":id,"max_passages":0}),
        json!({"entry_id":id,"max_documents":9}),
        json!({"entry_id":id,"attachment_ids":[attachment,attachment]}),
        json!({"entry_id":id,"include_body":false}),
        json!({"entry_id":id,"unknown":true}),
        json!({"entry_id":""}),
        json!({"entry_id":id,"if_source_version":0}),
    ] {
        assert_eq!(error_code(evidence::read(&db, &args)), "INVALID_ARGUMENT");
    }
    assert_eq!(
        error_code(evidence::read(
            &db,
            &json!({"entry_id":id,"account_id":"personal"})
        )),
        "NOT_FOUND"
    );
    assert_eq!(
        error_code(evidence::read(
            &db,
            &json!({"entry_id":id,"attachment_ids":["foreign"]})
        )),
        "NOT_FOUND"
    );
    assert_eq!(
        error_code(evidence::read(
            &db,
            &json!({"entry_id":id,"if_source_version":999})
        )),
        "CONTENT_CHANGED"
    );
}
struct ReplacingStore {
    db: RefCell<Database>,
}
impl EvidenceStore for ReplacingStore {
    fn evidence_snapshot(&self, e: &str) -> heed_core::application::Result<EvidenceSnapshot> {
        self.db.borrow().evidence_snapshot(e)
    }
    fn evidence_span(
        &self,
        s: &EvidenceSnapshot,
        d: &EvidenceDocument,
        start: usize,
        count: usize,
    ) -> heed_core::application::Result<String> {
        let text = self.db.borrow().evidence_span(s, d, start, count)?;
        ingest(
            &mut self.db.borrow_mut(),
            &s.entry_id,
            "replacement",
            "new attachment",
        );
        Ok(text)
    }
    fn evidence_validate(&self, s: &EvidenceSnapshot) -> heed_core::application::Result<()> {
        self.db.borrow().evidence_validate(s)
    }
}
#[test]
fn final_source_revalidation_rejects_changes_after_last_read() {
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    ingest(&mut db, &id, "original", "a");
    let store = ReplacingStore {
        db: RefCell::new(db),
    };
    assert_eq!(
        error_code(evidence::read(&store, &json!({"entry_id":id}))),
        "CONTENT_CHANGED"
    );
}
#[test]
fn parser_change_and_deactivation_invalidate_snapshot() {
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    ingest(&mut db, &id, "original", "a");
    let snapshot = db.evidence_snapshot(&id).unwrap();
    let mut fake = snapshot.clone();
    fake.source.as_mut().unwrap().parser_version += 1;
    assert!(db.evidence_validate(&fake).is_err());
    let fixture:FixtureSnapshot=serde_json::from_value(json!({"account_id":"work","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,"entries":[]})).unwrap();
    db.sync_snapshot(&fixture).unwrap();
    assert!(db.evidence_validate(&snapshot).is_err());
}
#[test]
fn actual_cli_and_rpc_expose_bounded_evidence_without_mutations() {
    use std::process::Command;
    let p = Profile::new();
    let mut db = Database::open(&p.db()).unwrap();
    let id = seed(&mut db);
    ingest(&mut db, &id, "readable evidence", "selected text");
    let attachment = ids(&db, &id)[0].clone();
    drop(db);
    let cli = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scripts/heed-cli.py");
    let output = Command::new("python3")
        .arg(cli)
        .args(["--core", env!("CARGO_BIN_EXE_heed-core"), "--db"])
        .arg(p.db())
        .args([
            "evidence",
            "get",
            &id,
            "--no-include-body",
            "--attachment-ids",
            &attachment,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let packet: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(packet["passages"].as_array().unwrap().len(), 1);
    assert_eq!(packet["passages"][0]["kind"], "attachment_text");
    let core =
        CoreRuntime::open(&p.db(), None, false, env!("CARGO_BIN_EXE_heed-core").into()).unwrap();
    let reply=core.response(&serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":"get_message_evidence","params":{"entry_id":id}})).unwrap());
    assert!(reply["result"]["packet_id"].is_string(), "{reply}");
    drop(core);
    let connection = rusqlite::Connection::open(p.db()).unwrap();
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
