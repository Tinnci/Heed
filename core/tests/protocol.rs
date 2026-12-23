use std::io::{Read, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn published_binary_imports_fixture_and_speaks_framed_rpc() {
    let root = std::env::temp_dir().join(format!("heed-core-test-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let database = root.join("mail.db");
    let fixture = root.join("fixture.json");
    std::fs::write(
        &fixture,
        serde_json::to_vec(&json!({
            "account_id": "test-account",
            "mailbox": "INBOX",
            "uidvalidity": 9,
            "uidnext": 4,
            "complete": true,
            "entries": [{
                "uid": 3,
                "internal_date": 1700000000,
                "sender": "Ada <ada@example.test>",
                "subject": "Design review",
                "flags": [],
                "body": "Please review the design."
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let executable = env!("CARGO_BIN_EXE_heed-core");
    let imported = Command::new(executable)
        .arg("sync-fixture")
        .arg(&database)
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );

    let mut process = Command::new(executable)
        .arg("serve")
        .arg(&database)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    let mut output = process.stdout.take().unwrap();
    let hello = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "hello", "params": {}
        }),
    );
    assert_eq!(hello["result"]["protocol_version"], 1);
    assert_eq!(hello["result"]["schema_version"], 19);
    let list = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "list_messages", "params": {"limit": 10}
        }),
    );
    assert_eq!(list["result"]["items"][0]["subject"], "Design review");
    let priority = exchange(
        &mut input,
        &mut output,
        json!({"jsonrpc": "2.0", "id": 8, "method": "list_priority", "params": {}}),
    );
    assert_eq!(priority["result"]["mode"], "priority");
    assert_eq!(
        priority["result"]["items"][0]["priority"]["model_version"],
        1
    );
    let search = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "search", "params": {"query": "review"}
        }),
    );
    assert_eq!(search["result"].as_array().unwrap().len(), 1);
    let entry_id = list["result"]["items"][0]["id"].as_str().unwrap();
    let queued = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "set_seen",
            "params": {"command_id": "test-command", "entry_id": entry_id, "seen": true}
        }),
    );
    assert_eq!(queued["result"]["status"], "pending");
    let repeated = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 5, "method": "set_seen",
            "params": {"command_id": "test-command", "entry_id": entry_id, "seen": true}
        }),
    );
    assert_eq!(queued["result"]["id"], repeated["result"]["id"]);
    let operation = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 6, "method": "get_operation",
            "params": {"command_id": "test-command"}
        }),
    );
    assert_eq!(operation["result"]["desired_seen"], true);
    let projected = exchange(
        &mut input,
        &mut output,
        json!({"jsonrpc": "2.0", "id": 7, "method": "list_messages", "params": {}}),
    );
    assert!(
        projected["result"]["items"][0]["flags"]
            .as_array()
            .unwrap()
            .contains(&json!("\\Seen"))
    );
    let reprioritized = exchange(
        &mut input,
        &mut output,
        json!({"jsonrpc": "2.0", "id": 9, "method": "list_priority", "params": {}}),
    );
    let reasons = reprioritized["result"]["items"][0]["priority"]["reasons"]
        .as_array()
        .unwrap();
    assert!(!reasons.iter().any(|reason| reason["code"] == "unread"));
    drop(input);
    assert!(process.wait().unwrap().success());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn second_core_process_cannot_open_the_same_profile_until_first_exits() {
    let root = std::env::temp_dir().join(format!("heed-profile-test-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let database = root.join("mail.db");
    let executable = env!("CARGO_BIN_EXE_heed-core");
    let mut first = Command::new(executable)
        .arg("serve")
        .arg(&database)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = first.stdin.take().unwrap();
    let mut output = first.stdout.take().unwrap();
    let hello = exchange(
        &mut input,
        &mut output,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "hello", "params": {}
        }),
    );
    assert_eq!(hello["result"]["schema_version"], 19);
    let blocked = Command::new(executable)
        .arg("rebuild-priority")
        .arg(&database)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("already in use"));
    drop(input);
    assert!(first.wait().unwrap().success());
    let reopened = Command::new(executable)
        .arg("rebuild-priority")
        .arg(&database)
        .output()
        .unwrap();
    assert!(
        reopened.status.success(),
        "{}",
        String::from_utf8_lossy(&reopened.stderr)
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn exchange(input: &mut impl Write, output: &mut impl Read, request: Value) -> Value {
    let bytes = serde_json::to_vec(&request).unwrap();
    input
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .unwrap();
    input.write_all(&bytes).unwrap();
    input.flush().unwrap();
    let mut header = [0u8; 4];
    output.read_exact(&mut header).unwrap();
    let mut response = vec![0u8; u32::from_be_bytes(header) as usize];
    output.read_exact(&mut response).unwrap();
    serde_json::from_slice(&response).unwrap()
}
