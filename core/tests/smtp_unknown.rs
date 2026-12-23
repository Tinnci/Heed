use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::thread;

use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn lost_final_data_reply_is_unknown_and_never_auto_retried() {
    let (port, fake_server) = spawn_fake_server(None);

    let root = std::env::temp_dir().join(format!("heed-smtp-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let database = root.join("mail.db");
    let config = write_config(&root, port);
    let executable = env!("CARGO_BIN_EXE_heed-core");
    let draft = json!({
        "command_id": "lost-ack-1", "account_id": "fake-smtp",
        "from": "sender@example.test", "to": ["recipient@example.test"],
        "subject": "Lost final reply", "body": "One copy only."
    });
    let prepared = rpc(executable, &database, "prepare_submission", draft.clone());
    assert_eq!(prepared["result"]["status"], "prepared");
    let repeat = rpc(executable, &database, "prepare_submission", draft);
    assert_eq!(prepared["result"]["id"], repeat["result"]["id"]);
    let first = Command::new(executable)
        .arg("flush-smtp")
        .arg(&database)
        .arg(&config)
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let outcome: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(outcome["status"], "outcome_unknown");
    fake_server.join().unwrap();
    let persisted = rpc(
        executable,
        &database,
        "get_submission",
        json!({"command_id": "lost-ack-1"}),
    );
    assert_eq!(persisted["result"]["status"], "outcome_unknown");
    let retry = Command::new(executable)
        .arg("flush-smtp")
        .arg(&database)
        .arg(&config)
        .output()
        .unwrap();
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert!(
        retry.stdout.is_empty(),
        "unknown outcome must never be automatically resent"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn explicit_final_rejection_is_distinct_from_lost_reply() {
    let (port, fake_server) = spawn_fake_server(Some(b"550 delivery rejected\r\n"));
    let root = std::env::temp_dir().join(format!("heed-smtp-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let database = root.join("mail.db");
    let config = write_config(&root, port);
    let executable = env!("CARGO_BIN_EXE_heed-core");
    let prepared = rpc(
        executable,
        &database,
        "prepare_submission",
        json!({
            "command_id": "rejected-1", "account_id": "fake-smtp",
            "from": "sender@example.test", "to": ["recipient@example.test"],
            "subject": "Lost final reply", "body": "Server rejection."
        }),
    );
    assert_eq!(prepared["result"]["status"], "prepared");
    let first = Command::new(executable)
        .arg("flush-smtp")
        .arg(&database)
        .arg(&config)
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let outcome: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(outcome["status"], "rejected");
    assert_eq!(outcome["response_code"], "550");
    fake_server.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pre_data_recipient_rejection_is_distinct_and_never_sends_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let fake_server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut io = BufReader::new(stream);
        io.get_mut().write_all(b"220 fake ESMTP\r\n").unwrap();
        let mut line = String::new();
        io.read_line(&mut line).unwrap();
        assert!(line.starts_with("EHLO "), "{line}");
        io.get_mut()
            .write_all(b"250-fake\r\n250 8BITMIME\r\n")
            .unwrap();
        line.clear();
        io.read_line(&mut line).unwrap();
        assert!(line.starts_with("MAIL FROM:"), "{line}");
        io.get_mut().write_all(b"250 sender OK\r\n").unwrap();
        line.clear();
        io.read_line(&mut line).unwrap();
        assert!(line.starts_with("RCPT TO:"), "{line}");
        io.get_mut()
            .write_all(b"550 recipient rejected\r\n")
            .unwrap();
        line.clear();
        let trailing = io.read_line(&mut line).unwrap_or(0);
        assert!(
            trailing == 0 || !line.starts_with("DATA"),
            "DATA must never be sent after pre-DATA rejection: {line:?}"
        );
    });
    let root = std::env::temp_dir().join(format!("heed-smtp-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let database = root.join("mail.db");
    let config = write_config(&root, port);
    let executable = env!("CARGO_BIN_EXE_heed-core");
    let prepared = rpc(
        executable,
        &database,
        "prepare_submission",
        json!({
            "command_id": "pre-data-550-1", "account_id": "fake-smtp",
            "from": "sender@example.test", "to": ["recipient@example.test"],
            "subject": "Pre-DATA rejection", "body": "Must not leave client."
        }),
    );
    assert_eq!(prepared["result"]["status"], "prepared");
    let first = Command::new(executable)
        .arg("flush-smtp")
        .arg(&database)
        .arg(&config)
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let outcome: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(outcome["status"], "pre_data_failed");
    assert_eq!(outcome["response_code"], "550");
    fake_server.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

fn spawn_fake_server(final_reply: Option<&'static [u8]>) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut io = BufReader::new(stream);
        io.get_mut().write_all(b"220 fake ESMTP\r\n").unwrap();
        let mut line = String::new();
        io.read_line(&mut line).unwrap();
        assert!(line.starts_with("EHLO "), "{line}");
        io.get_mut()
            .write_all(b"250-fake\r\n250 8BITMIME\r\n")
            .unwrap();
        line.clear();
        io.read_line(&mut line).unwrap();
        assert!(line.starts_with("MAIL FROM:"), "{line}");
        io.get_mut().write_all(b"250 sender OK\r\n").unwrap();
        line.clear();
        io.read_line(&mut line).unwrap();
        assert!(line.starts_with("RCPT TO:"), "{line}");
        io.get_mut().write_all(b"250 recipient OK\r\n").unwrap();
        line.clear();
        io.read_line(&mut line).unwrap();
        assert_eq!(line, "DATA\r\n");
        io.get_mut().write_all(b"354 send message\r\n").unwrap();
        let mut received = String::new();
        loop {
            line.clear();
            io.read_line(&mut line).unwrap();
            if line == ".\r\n" {
                break;
            }
            received.push_str(&line);
        }
        assert!(received.contains("Subject: Lost final reply"));
        if let Some(reply) = final_reply {
            io.get_mut().write_all(reply).unwrap();
        }
    });
    (port, handle)
}

fn write_config(root: &std::path::Path, port: u16) -> std::path::PathBuf {
    let config = root.join("smtp.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&json!({
            "account_id": "fake-smtp", "host": "127.0.0.1", "port": port,
            "transport": "local_plaintext"
        }))
        .unwrap(),
    )
    .unwrap();
    config
}

fn rpc(executable: &str, database: &std::path::Path, method: &str, params: Value) -> Value {
    let mut child = Command::new(executable)
        .arg("serve")
        .arg(database)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = serde_json::to_vec(&json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params
    }))
    .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(&(request.len() as u32).to_be_bytes())
        .unwrap();
    input.write_all(&request).unwrap();
    drop(input);
    let mut output = child.stdout.take().unwrap();
    let mut header = [0u8; 4];
    output.read_exact(&mut header).unwrap();
    let mut body = vec![0u8; u32::from_be_bytes(header) as usize];
    output.read_exact(&mut body).unwrap();
    assert!(child.wait().unwrap().success());
    serde_json::from_slice(&body).unwrap()
}
