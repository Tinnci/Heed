#![cfg(unix)]
use heed_core::{
    db::Database,
    model::FixtureSnapshot,
    protocol::{read_frame, write_response},
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;
struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
}
impl Client {
    fn start(path: &Path) -> Self {
        Self::configured(path, None)
    }
    fn configured(path: &Path, config: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_heed-core"));
        command.arg("serve-shared").arg(path);
        if let Some(config) = config {
            command.arg(config);
        }
        let mut child = command
            .env("HEED_OWNER_IDLE_SECONDS", "1")
            .env("HEED_IMAP_PASSWORD", "synthetic-test-only")
            .env("HEED_IMAP_READ_TIMEOUT_SECONDS", "5")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: child.stdout.take().unwrap(),
            child,
        }
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        write_response(
            self.input.as_mut().unwrap(),
            &json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
        )
        .unwrap();
        serde_json::from_slice(&read_frame(&mut self.output).unwrap().unwrap()).unwrap()
    }
    fn close(&mut self) {
        self.input.take();
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn idle_owner_keeps_in_flight_sync_alive_and_joins_it_before_releasing_profile() {
    let root = std::env::temp_dir().join(format!("heed-owner-sync-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    drop(Database::open(&path).unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let config = root.join("imap.json");
    std::fs::write(&config,serde_json::to_vec(&json!({"account_id":"a","host":"127.0.0.1","port":listener.local_addr().unwrap().port(),"username":"test","mailbox":"INBOX","transport":"local_plaintext"})).unwrap()).unwrap();
    let (connected, observed) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        connected.send(()).unwrap();
        // Withhold greeting until the idle timeout has passed. No mailbox mutation.
        let _ = wait.recv_timeout(Duration::from_secs(5));
        let _ = stream.write_all(b"* BYE synthetic sync failure\r\n");
    });
    let mut first = Client::configured(&path, Some(&config));
    let hello = first.call("hello", json!({}));
    let pid = hello["result"]["core_pid"].as_u64().unwrap() as i32;
    observed.recv_timeout(Duration::from_secs(3)).unwrap();
    first.close();
    std::thread::sleep(Duration::from_millis(1500));
    let mut second = Client::start(&path);
    let reused = second.call("hello", json!({}));
    // Release before assertion so a failing baseline does not leave a stalled peer.
    let _ = release.send(());
    server.join().unwrap();
    let same_owner = reused["result"]["core_pid"].as_u64() == Some(pid as u64);
    second.close();
    let deadline = Instant::now() + Duration::from_secs(5);
    let endpoint = heed_core::local_owner::endpoint(&path).unwrap();
    while endpoint.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        same_owner,
        "in-flight sync must keep its original owner alive past idle timeout"
    );
    assert!(!endpoint.exists());
    let db = Database::open(&path).unwrap();
    let status = db.get_sync_status("a", "INBOX").unwrap().unwrap();
    assert_eq!(status.phase, "error");
    assert_eq!(status.error_code.as_deref(), Some("imap_sync_failed"));
    drop(db);
    let _ = std::fs::remove_dir_all(root);
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn two_clients_share_owner_intents_and_shutdown_without_replaying_side_effects() {
    let root = std::env::temp_dir().join(format!("heed-owner-test-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    let snapshot: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,
        "entries":[{"uid":1,"internal_date":1,"sender":"a@example.test","subject":"owner","body":"text"}]})).unwrap();
    db.sync_snapshot(&snapshot).unwrap();
    let id = db.list_messages(None, 1).unwrap().items[0].id.clone();
    drop(db);
    let stale = heed_core::local_owner::endpoint(&path).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());
    let mut first = Client::start(&path);
    let mut second = Client::start(&path);
    let one = first.call("hello", json!({}));
    let two = second.call("hello", json!({}));
    assert_eq!(one["result"]["core_pid"], two["result"]["core_pid"]);
    assert!(
        Database::open(&path).is_err(),
        "owner remains the only writer"
    );
    let command = json!({"command_id":"shared-intent","entry_id":id,"seen":true});
    assert_eq!(
        first.call("set_seen", command.clone())["result"]["status"],
        "pending"
    );
    assert_eq!(
        second.call("set_seen", command)["result"]["command_id"],
        "shared-intent"
    );
    first.close();
    assert_eq!(
        second.call("get_message", json!({"id":id}))["result"]["flags"],
        json!(["\\Seen"])
    );
    // A mismatched configuration cannot silently select a different remote account.
    let endpoint = heed_core::local_owner::endpoint(&path).unwrap();
    let mut mismatch = std::os::unix::net::UnixStream::connect(&endpoint).unwrap();
    write_response(
        &mut mismatch,
        &json!({"transport":"heed-local-owner","version":1,"configuration":"other"}),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_slice(&read_frame(&mut mismatch).unwrap().unwrap()).unwrap();
    assert_eq!(reply["error"]["code"], "OWNER_CONFIGURATION_MISMATCH");
    drop(mismatch);
    // Invalid framing disconnects only its client.
    let mut malformed = std::os::unix::net::UnixStream::connect(&endpoint).unwrap();
    malformed.write_all(&u32::MAX.to_be_bytes()).unwrap();
    let mut byte = [0];
    assert_eq!(malformed.read(&mut byte).unwrap(), 0);
    assert_eq!(
        second.call("get_entry_operation", json!({"id":id}))["result"]["status"],
        "pending"
    );
    let cli = Command::new("python3")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/heed-cli.py"))
        .arg("--core")
        .arg(env!("CARGO_BIN_EXE_heed-core"))
        .arg("--db")
        .arg(&path)
        .args(["--shared-core", "message", "get", &id])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&cli.stdout).unwrap()["message"]["subject"],
        "owner"
    );
    // One established proxy plus fifteen idle clients exhausts the bounded pool.
    let mut held = Vec::new();
    for _ in 0..15 {
        let mut socket = std::os::unix::net::UnixStream::connect(&endpoint).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write_response(
            &mut socket,
            &json!({"transport":"heed-local-owner","version":1,"configuration":null}),
        )
        .unwrap();
        let hello: Value =
            serde_json::from_slice(&read_frame(&mut socket).unwrap().unwrap()).unwrap();
        assert_eq!(hello["version"], 1);
        held.push(socket);
    }
    let mut excess = std::os::unix::net::UnixStream::connect(&endpoint).unwrap();
    excess
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let busy: Value = serde_json::from_slice(&read_frame(&mut excess).unwrap().unwrap()).unwrap();
    assert_eq!(busy["error"]["code"], "CORE_BUSY");
    drop(excess);
    drop(held);
    second.close();
    let deadline = Instant::now() + Duration::from_secs(5);
    while endpoint.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !endpoint.exists(),
        "last disconnect removes the socket after idle grace"
    );
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get_operation("shared-intent").unwrap().unwrap().status,
        "pending"
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn shared_snapshot_releases_database_mutex_and_rejects_overlapping_backups() {
    let root = std::env::temp_dir().join(format!("heed-owner-backup-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    let snapshot: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,
        "entries":[{"uid":1,"internal_date":1,"sender":"test@example.test","subject":"snapshot","body":"text"}]})).unwrap();
    db.sync_snapshot(&snapshot).unwrap();
    drop(db);
    // Synthetic padding makes the actual SQLite copy observable without adding a
    // production test hook or depending on a numeric response-time threshold.
    let padding = rusqlite::Connection::open(&path).unwrap();
    padding
        .execute_batch("CREATE TABLE snapshot_test_padding(bytes BLOB);")
        .unwrap();
    padding
        .execute(
            "INSERT INTO snapshot_test_padding VALUES(zeroblob(?1))",
            [192 * 1024 * 1024],
        )
        .unwrap();
    drop(padding);
    let mut first = Client::start(&path);
    let mut second = Client::start(&path);
    assert_eq!(
        first.call("hello", json!({}))["result"]["core_pid"],
        second.call("hello", json!({}))["result"]["core_pid"]
    );
    let (complete, finished) = std::sync::mpsc::channel();
    let task = std::thread::spawn(move || {
        let reply = first.call("backup_database", json!({}));
        complete.send(()).unwrap();
        first.close();
        reply
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let directory = root.join("backups");
    loop {
        if std::fs::read_dir(&directory).is_ok_and(|mut entries| {
            entries.any(|entry| {
                entry.is_ok_and(|entry| {
                    entry
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "part")
                })
            })
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline && finished.try_recv().is_err(),
            "snapshot finished before overlap could be observed"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let busy = second.call("backup_database", json!({}));
    let read = second.call("list_messages", json!({}));
    let overlapped = finished.try_recv().is_err();
    let backup = task.join().unwrap();
    assert_eq!(busy["error"]["data"]["code"], "CORE_BUSY");
    assert_eq!(busy["error"]["data"]["retryable"], true);
    assert_eq!(read["result"]["items"][0]["subject"], "snapshot");
    assert!(
        overlapped,
        "ordinary reads must finish while the copy is still running"
    );
    let copied = Path::new(backup["result"]["backup"].as_str().unwrap());
    let snapshot = rusqlite::Connection::open(copied).unwrap();
    assert_eq!(
        snapshot
            .query_row("SELECT length(bytes) FROM snapshot_test_padding", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        192 * 1024 * 1024
    );
    assert_eq!(
        snapshot
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    drop(snapshot);
    assert!(
        std::fs::read_dir(directory).unwrap().all(|entry| entry
            .unwrap()
            .path()
            .extension()
            .unwrap()
            != "part")
    );
    second.close();
    let endpoint = heed_core::local_owner::endpoint(&path).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while endpoint.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!endpoint.exists());
    std::fs::remove_dir_all(root).unwrap();
}
