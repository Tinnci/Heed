//! Concrete IMAP adapter coverage for the Sent-copy service's uncertainty fence.
use heed_core::{
    db::Database,
    imap_source::{ImapConfig, Transport},
    local_application::{LocalService, PreparedLocal},
    remote_work::RemoteControl,
    sent_copy::{self, SentCopyConfig, SentCopyPolicy},
};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
enum Fault {
    BeforeAppend,
    LostAppendReply,
    SuccessfulAppend,
    ReconcileAbsent,
}
fn peer(
    fault: Fault,
    control: RemoteControl,
) -> (u16, Arc<Mutex<Vec<String>>>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&commands);
    let handle = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut io = BufReader::new(socket);
        io.get_mut().write_all(b"* OK synthetic peer\r\n").unwrap();
        loop {
            let mut line = String::new();
            match io.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                _ => {}
            }
            observed.lock().unwrap().push(line.trim_end().into());
            let tag = line.split_whitespace().next().unwrap();
            let response = if line.contains(" LOGIN ") {
                format!("{tag} OK login\r\n")
            } else if line.contains(" CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1 ID\r\n{tag} OK capability\r\n")
            } else if line.contains(" ID ") {
                format!("* ID NIL\r\n{tag} OK identity\r\n")
            } else if line.contains(" EXAMINE ") {
                format!(
                    "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] epoch\r\n* OK [UIDNEXT 1] next\r\n{tag} OK [READ-ONLY] examined\r\n"
                )
            } else if line.contains(" UID SEARCH ") {
                if matches!(fault, Fault::BeforeAppend) {
                    control.cancel();
                }
                format!("* SEARCH\r\n{tag} OK search\r\n")
            } else if line.contains(" APPEND ") {
                assert!(
                    !matches!(fault, Fault::BeforeAppend | Fault::ReconcileAbsent),
                    "unexpected APPEND"
                );
                let size: usize = line
                    .rsplit_once('{')
                    .unwrap()
                    .1
                    .trim()
                    .trim_end_matches('}')
                    .parse()
                    .unwrap();
                io.get_mut().write_all(b"+ ready\r\n").unwrap();
                let mut raw = vec![0; size + 2];
                io.read_exact(&mut raw).unwrap();
                assert!(String::from_utf8_lossy(&raw).contains("frozen Sent MIME"));
                if matches!(fault, Fault::LostAppendReply) {
                    control.cancel();
                    break;
                }
                format!("{tag} OK [APPENDUID 1 1] saved\r\n")
            } else if line.contains(" LOGOUT") {
                let _ = io
                    .get_mut()
                    .write_all(format!("* BYE done\r\n{tag} OK logout\r\n").as_bytes());
                break;
            } else {
                panic!("unexpected synthetic command: {line}");
            };
            if io.get_mut().write_all(response.as_bytes()).is_err() {
                break;
            }
        }
    });
    (port, commands, handle)
}
fn config(port: u16) -> SentCopyConfig {
    SentCopyConfig {
        imap: ImapConfig {
            account_id: "a".into(),
            host: "127.0.0.1".into(),
            port,
            username: "synthetic".into(),
            mailbox: "Sent".into(),
            mailboxes: Vec::new(),
            transport: Transport::LocalPlaintext,
        },
        sent_copy_policy: SentCopyPolicy::ManualAppend,
    }
}
#[test]
fn concrete_sent_adapter_cancels_before_append_and_retains_unknown_after_lost_reply() {
    for fault in [
        Fault::BeforeAppend,
        Fault::LostAppendReply,
        Fault::SuccessfulAppend,
    ] {
        let root =
            std::env::temp_dir().join(format!("heed-sent-transport-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("mail.db");
        let mut db = Database::open(&path).unwrap();
        let prepared=PreparedLocal::parse("prepare_submission",&json!({"command_id":"c","account_id":"a","from":"s@example.test","to":["to@example.test"],"subject":"Sent","body":"frozen Sent MIME"})).unwrap();
        LocalService::new(&mut db)
            .execute_prepared(prepared)
            .unwrap();
        let record = db.get_submission("c").unwrap().unwrap();
        db.transition_submission(&record.id, "prepared", "outcome_unknown", None)
            .unwrap();
        db.transition_submission(&record.id, "outcome_unknown", "accepted", Some("250"))
            .unwrap();
        let control = RemoteControl::new(Duration::from_secs(2));
        let (port, commands, server) = peer(fault, control.clone());
        let started = Instant::now();
        let result = sent_copy::flush_one_controlled(&config(port), "synthetic", &mut db, &control);
        assert!(started.elapsed() < Duration::from_secs(3));
        server.join().unwrap();
        let observed = commands.lock().unwrap();
        assert!(observed.iter().any(|c| c.contains(" ID ")));
        match fault {
            Fault::BeforeAppend => {
                assert!(result.is_err());
                assert_eq!(
                    db.get_submission("c").unwrap().unwrap().sent_copy_status,
                    "not_started"
                );
                assert!(!observed.iter().any(|c| c.contains(" APPEND ")));
            }
            Fault::LostAppendReply => {
                assert_eq!(result.unwrap().unwrap().sent_copy_status, "outcome_unknown");
                drop(db);
                db = Database::open(&path).unwrap();
                let fresh = RemoteControl::new(Duration::from_secs(2));
                // No remaining eligible intent: no connection to the now closed peer.
                assert!(
                    sent_copy::flush_one_controlled(&config(port), "synthetic", &mut db, &fresh)
                        .unwrap()
                        .is_none()
                );
                let (port, commands, server) = peer(Fault::ReconcileAbsent, fresh);
                assert_eq!(
                    sent_copy::reconcile(&config(port), "synthetic", &mut db, "c")
                        .unwrap()
                        .sent_copy_status,
                    "outcome_unknown"
                );
                server.join().unwrap();
                assert!(
                    !commands
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|c| c.contains(" APPEND "))
                );
            }
            Fault::SuccessfulAppend => {
                assert_eq!(result.unwrap().unwrap().sent_copy_status, "saved")
            }
            Fault::ReconcileAbsent => unreachable!(),
        }
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
