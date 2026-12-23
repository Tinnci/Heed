use heed_core::{db::Database, model::FixtureSnapshot, runtime::CoreRuntime};
use serde_json::json;

#[test]
fn library_runtime_uses_the_supplied_core_executable_for_parser_children() {
    let root = std::env::temp_dir().join(format!("heed-library-runtime-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    let fixture: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"s@example.test","subject":"library"}]})).unwrap();
    db.sync_snapshot(&fixture).unwrap();
    let id = db.list_messages(None, 10).unwrap().items.remove(0).id;
    let reference = db.remote_entry_ref(&id, "a").unwrap().unwrap();
    db.cache_raw_source(
        &id,
        "a",
        &reference,
        b"Content-Type: text/plain; charset=utf-8\r\n\r\nexplicit worker path",
        1,
    )
    .unwrap();
    drop(db);
    // current_exe() here is a Rust test runner; child execution must use this path.
    let runtime =
        CoreRuntime::open(&path, None, false, env!("CARGO_BIN_EXE_heed-core").into()).unwrap();
    let invoke = |method, params| {
        runtime.response(
            &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
                .unwrap(),
        )
    };
    let result = invoke("run_index_jobs", json!({"limit":1}));
    assert_eq!(result["result"]["succeeded"], 1, "{result}");
    assert_eq!(result["result"]["failed"], 0, "{result}");
    let message = invoke("get_message", json!({"id":id}));
    assert_eq!(message["result"]["body"], "explicit worker path");
    drop(runtime);
    assert!(
        Database::open(&path).is_ok(),
        "runtime must release profile ownership"
    );
    std::fs::remove_dir_all(root).unwrap();
}
