use heed_core::{content, db::Database, model::FixtureSnapshot, parse_worker};
use serde_json::json;
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn fixture(db: &mut Database) -> String {
    let f: FixtureSnapshot = serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,"complete":true,
        "entries":[{"uid":1,"sender":"synthetic@example.test","subject":"PDF fixture","internal_date":1,"flags":[]}]})).unwrap();
    db.sync_snapshot(&f).unwrap();
    db.list_messages(None, 10).unwrap().items.remove(0).id
}
fn cache(db: &mut Database, entry: &str, raw: &[u8]) {
    let remote = db.remote_entry_ref(entry, "a").unwrap().unwrap();
    db.cache_raw_source(entry, "a", &remote, raw, 1).unwrap();
}
fn pdf() -> Vec<u8> {
    let text = "BT /F1 12 Tf 72 720 Td (quasar attachment evidence) Tj ET";
    let objects = ["<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream",text.len())];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in &offsets[1..] {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    bytes
}

#[test]
fn pdf_worker_search_and_source_navigation_preserve_page_and_version() {
    if !heed_core::worker_sandbox::supported() {
        return;
    }
    use base64::Engine;
    let mime = format!(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nbody remains readable\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=report.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--x\r\nContent-Type: application/pdf\r\n\r\n%PDF-broken\r\n--x--\r\n",
        base64::engine::general_purpose::STANDARD.encode(pdf())
    );
    // Owner-side parsing never enables the PDF adapter.
    assert!(
        !content::parse(mime.as_bytes())
            .unwrap()
            .documents
            .iter()
            .any(|d| d.page_number.is_some())
    );
    let parsed = parse_worker::parse_isolated(
        Path::new(env!("CARGO_BIN_EXE_heed-core")),
        mime.as_bytes(),
        Duration::from_secs(15),
    )
    .unwrap();
    assert!(
        parsed
            .documents
            .iter()
            .any(|d| d.page_number == Some(1) && d.text.contains("quasar")),
        "{parsed:?}"
    );
    let profile = Profile::new();
    let mut db = Database::open(&profile.0.join("mail.db")).unwrap();
    let entry = fixture(&mut db);
    cache(&mut db, &entry, mime.as_bytes());
    let claim = db.claim_index_job(2).unwrap().unwrap();
    assert!(db.finish_index_job(&claim, Ok(&parsed), 3).unwrap());
    let manifest = db.content_manifest(&entry).unwrap();
    assert_eq!(manifest["coverage"]["state"], "partial");
    let result =
        heed_core::content_service::read(&db, "search_content", &json!({"query":"quasar"}))
            .unwrap();
    let hit = &result["items"][0];
    assert_eq!(hit["locator"]["page_number"], 1);
    let document = db
        .read_document(
            &entry,
            hit["document_id"].as_str().unwrap(),
            0,
            4000,
            hit["source_version"].as_i64(),
        )
        .unwrap();
    assert_eq!(document["locator"]["page_number"], 1);
    assert!(document["text"].as_str().unwrap().contains("quasar"));
    assert!(
        db.read_document(
            &entry,
            hit["document_id"].as_str().unwrap(),
            0,
            4000,
            Some(999)
        )
        .is_err()
    );
}

#[test]
fn durable_cancel_fences_late_results_and_requires_explicit_retry() {
    let profile = Profile::new();
    let mut db = Database::open(&profile.0.join("mail.db")).unwrap();
    let entry = fixture(&mut db);
    let raw = b"Content-Type: text/plain\r\n\r\nlate result";
    cache(&mut db, &entry, raw);
    let claim = db.claim_index_job(2).unwrap().unwrap();
    let parsed = content::parse(raw).unwrap();
    assert_eq!(db.cancel_index_jobs(3).unwrap()["cancelled"], 1);
    drop(db);
    let mut db = Database::open(&profile.0.join("mail.db")).unwrap();
    assert!(!db.finish_index_job(&claim, Ok(&parsed), 4).unwrap());
    assert!(db.publish_ingested_content(&entry, &parsed, 4).is_err());
    assert!(db.claim_index_job(5).unwrap().is_none());
    assert_eq!(
        db.content_manifest(&entry).unwrap()["coverage"]["state"],
        "cancelled"
    );
    db.retry_index_job(&claim.id).unwrap();
    let next = db.claim_index_job(6).unwrap().unwrap();
    assert!(db.finish_index_job(&next, Ok(&parsed), 7).unwrap());
    assert_eq!(
        db.content_manifest(&entry).unwrap()["coverage"]["state"],
        "complete"
    );
    assert!(
        db.runtime_storage_status().unwrap()["logical_bytes"]["raw_mime"]
            .as_u64()
            .unwrap()
            > 0
    );
    let model = heed_core::embedding::Model {
        model_id: "synthetic".into(),
        directory: profile.0.clone(),
        identity: json!({"dimension":384}),
    };
    db.configure_model(&model, 8).unwrap();
    let embedding = db.claim_embedding_job(9).unwrap().unwrap();
    assert_eq!(db.cancel_index_jobs(10).unwrap()["cancelled"], 1);
    let mut vector = vec![0.0; 384];
    vector[0] = 1.0;
    let segments = vec![heed_core::embedding::Segment {
        start: 0,
        end: embedding.text.chars().count(),
        vector,
    }];
    assert!(
        !db.finish_embedding_job(&embedding, Ok(&segments), 11)
            .unwrap()
    );
    assert_eq!(db.semantic_status().unwrap()["indexed_chunks"], 0);
}

#[test]
fn cancellation_reaps_a_stalled_parser_promptly() {
    let started = Instant::now();
    let error = parse_worker::parse_controlled(
        Path::new(env!("CARGO_BIN_EXE_heed-core")),
        b"x",
        Duration::from_secs(15),
        &|| true,
    )
    .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<heed_core::error::CoreError>()
            .unwrap()
            .code(),
        "TASK_CANCELLED"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(unix)]
#[test]
fn running_worker_cancellation_reaps_child_and_fences_publication() {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    let profile = Profile::new();
    let executable = profile.0.join("stalled-parser");
    std::fs::write(&executable, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancelled);
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        signal.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let result =
        parse_worker::parse_controlled(&executable, b"synthetic", Duration::from_secs(15), &|| {
            cancelled.load(Ordering::Acquire)
        });
    thread.join().unwrap();
    assert_eq!(
        result
            .unwrap_err()
            .downcast_ref::<heed_core::error::CoreError>()
            .unwrap()
            .code(),
        "TASK_CANCELLED"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[cfg(unix)]
#[test]
fn runtime_cancel_stops_an_active_batch_without_waiting_for_its_slot() {
    use std::{os::unix::fs::PermissionsExt, sync::Arc};
    let profile = Profile::new();
    let executable = profile.0.join("runtime-parser");
    std::fs::write(&executable, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = profile.0.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    let entry = fixture(&mut db);
    cache(
        &mut db,
        &entry,
        b"Content-Type: text/plain\r\n\r\nsynthetic",
    );
    drop(db);
    let runtime =
        Arc::new(heed_core::runtime::CoreRuntime::open(&path, None, false, executable).unwrap());
    let request = |method: &str| {
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":{}})).unwrap()
    };
    let worker = Arc::clone(&runtime);
    let frame = request("run_index_jobs");
    let thread = std::thread::spawn(move || worker.response(&frame));
    let started = Instant::now();
    loop {
        let jobs = runtime.response(&request("get_index_jobs"));
        if jobs["result"]["items"][0]["status"] == "running" {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    let cancelled = runtime.response(&request("cancel_index_jobs"));
    assert_eq!(cancelled["result"]["cancelled"], 1);
    let reply = thread.join().unwrap();
    assert_eq!(reply["error"]["data"]["code"], "TASK_CANCELLED");
    assert!(started.elapsed() < Duration::from_secs(2));
    let jobs = runtime.response(&request("get_index_jobs"));
    assert_eq!(jobs["result"]["items"][0]["last_error"], "TASK_CANCELLED");
    let status = runtime.response(&request("get_runtime_status"));
    assert!(
        status["result"]["timings"]["samples"]["parse_worker"]["count"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[cfg(all(unix, feature = "local-embeddings"))]
#[test]
fn cancellation_interrupts_model_startup_and_inference_waits() {
    use std::os::unix::fs::PermissionsExt;
    let profile = Profile::new();
    let executable = profile.0.join("embedding-peer");
    let model = heed_core::embedding::Model {
        model_id: "synthetic".into(),
        directory: profile.0.clone(),
        identity: json!({}),
    };
    std::fs::write(&executable, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let started = Instant::now();
    let result = heed_core::embedding::Worker::start_controlled(&executable, &model, &|| {
        started.elapsed() > Duration::from_millis(100)
    });
    assert_eq!(
        result
            .err()
            .unwrap()
            .downcast_ref::<heed_core::error::CoreError>()
            .unwrap()
            .code(),
        "TASK_CANCELLED"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    std::fs::write(&executable,"#!/usr/bin/python3\nimport sys,struct,time\nb=b'{\"ready\":\"synthetic\"}'\nsys.stdout.buffer.write(struct.pack('>I',len(b))+b)\nsys.stdout.buffer.flush()\ntime.sleep(30)\n").unwrap();
    let mut worker = heed_core::embedding::Worker::start(&executable, &model).unwrap();
    let started = Instant::now();
    let result = worker.embed_controlled("query", "synthetic", &|| {
        started.elapsed() > Duration::from_millis(100)
    });
    assert_eq!(
        result
            .unwrap_err()
            .downcast_ref::<heed_core::error::CoreError>()
            .unwrap()
            .code(),
        "TASK_CANCELLED"
    );
    drop(worker);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn parent_control_is_available_while_stdio_is_blocked() {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    for mode in if cfg!(unix) {
        vec!["serve", "serve-shared"]
    } else {
        vec!["serve"]
    } {
        let profile = Profile::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut child = Command::new(env!("CARGO_BIN_EXE_heed-core"))
            .arg(mode)
            .arg(profile.0.join("mail.db"))
            .env(
                "HEED_CONTROL_ADDRESS",
                listener.local_addr().unwrap().to_string(),
            )
            .env("HEED_CONTROL_TOKEN", &token)
            .env("HEED_OWNER_IDLE_SECONDS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(started.elapsed() < Duration::from_secs(10));
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("{e}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut auth = [0; 32];
        stream.read_exact(&mut auth).unwrap();
        assert_eq!(&auth, token.as_bytes());
        // A normal request is only partially written, leaving its read loop blocked.
        child.stdin.as_mut().unwrap().write_all(&[0, 0]).unwrap();
        for (id, method, params) in [
            (1, "get_runtime_status", json!({})),
            (2, "cancel_index_jobs", json!({})),
            (3, "set_background_indexing", json!({"mode":"paused"})),
            (4, "get_background_indexing", json!({})),
            (5, "list_messages", json!({})),
        ] {
            heed_core::protocol::write_response(
                &mut stream,
                &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .unwrap();
            let reply: serde_json::Value = serde_json::from_slice(
                &heed_core::protocol::read_frame(&mut stream)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(reply["id"], id);
            if id == 5 {
                assert!(reply.get("error").is_some());
            } else {
                assert!(reply.get("result").is_some(), "{reply}");
                if id == 3 || id == 4 {
                    assert_eq!(reply["result"]["mode"], "paused");
                }
            }
        }
        drop(stream);
        child.stdin.take();
        let _ = child.wait().unwrap();
        if mode == "serve-shared" {
            std::thread::sleep(Duration::from_millis(1300));
        }
    }
}

#[test]
fn confined_probe() {
    if std::env::var_os("HEED_TEST_CONFINED_PROBE").is_none() {
        return;
    }
    heed_core::worker_sandbox::enter().unwrap();
    assert!(std::fs::read("/etc/passwd").is_err());
    assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err());
    assert!(std::process::Command::new("/bin/true").spawn().is_err());
    std::process::exit(0);
}
#[test]
fn sandbox_rejects_files_network_and_process_creation() {
    if !heed_core::worker_sandbox::supported() {
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "confined_probe", "--nocapture"])
        .env("HEED_TEST_CONFINED_PROBE", "1")
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn generated_contracts_are_current() {
    assert!(
        std::process::Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../scripts/generate-api.py"
            ))
            .arg("--check")
            .status()
            .unwrap()
            .success()
    );
}

struct Profile(std::path::PathBuf);
impl Profile {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("heed-followups-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
