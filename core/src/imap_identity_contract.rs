//! Regression contracts from the independent IMAP ID review, plus I/O boundaries.
use std::io::{self, Cursor, Read, Write};
use std::sync::{Arc, Mutex};

struct Wire {
    input: Cursor<Vec<u8>>,
    output: Arc<Mutex<Vec<u8>>>,
}
impl Read for Wire {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.input.read(bytes)
    }
}
impl Write for Wire {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.output.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn session(reply: &str) -> (imap::Session<Wire>, Arc<Mutex<Vec<u8>>>) {
    let output = Arc::new(Mutex::new(Vec::new()));
    let mut client = imap::Client::new(Wire {
        input: Cursor::new(format!("* OK ready\r\na1 OK login\r\n{reply}").into_bytes()),
        output: output.clone(),
    });
    client.read_greeting().unwrap();
    (
        client
            .login("synthetic", "synthetic")
            .unwrap_or_else(|_| panic!("login")),
        output,
    )
}
const CAPS: &str = "* CAPABILITY IMAP4rev1 ID\r\na2 OK capabilities\r\n";
fn must_stop(reply: &str) {
    let (mut client, output) = session(reply);
    let result = crate::imap_identity::identify(&mut client);
    // Model the caller's question-mark boundary: only Ok permits a mailbox command.
    if result.is_ok() {
        let _ = client.examine("INBOX");
    }
    assert!(
        result.is_err(),
        "identification accepted a dead/invalid connection; output={}",
        String::from_utf8_lossy(&output.lock().unwrap())
    );
    let error = result.err().expect("identification must fail");
    assert_eq!(error.to_string(), "IMAP client identification failed");
    assert!(!format!("{error:?}").contains("PRIVATE_SENTINEL"));
    assert!(!String::from_utf8_lossy(&output.lock().unwrap()).contains("EXAMINE"));
}
macro_rules! reject {
    ($name:ident, $reply:expr) => {
        #[test]
        fn $name() {
            must_stop(&$reply);
        }
    };
}
reject!(
    bye_before_id_ok,
    format!("{CAPS}* BYE PRIVATE_SENTINEL\r\na3 OK done\r\na4 OK examine\r\n")
);
reject!(
    bye_before_id_no,
    format!("{CAPS}* BYE PRIVATE_SENTINEL\r\na3 NO refusal\r\na4 OK examine\r\n")
);
reject!(
    bye_before_id_bad,
    format!("{CAPS}* BYE PRIVATE_SENTINEL\r\na3 BAD refusal\r\na4 OK examine\r\n")
);
reject!(
    bye_before_capability_ok,
    "* BYE PRIVATE_SENTINEL\r\n* CAPABILITY IMAP4rev1 ID\r\na2 OK done\r\na3 OK id\r\na4 OK examine\r\n"
);
reject!(
    bye_before_capability_no,
    "* BYE PRIVATE_SENTINEL\r\na2 NO refusal\r\na3 OK examine\r\n"
);
reject!(
    bye_before_capability_bad,
    "* BYE PRIVATE_SENTINEL\r\na2 BAD refusal\r\na3 OK examine\r\n"
);
reject!(wrong_id_tag, format!("{CAPS}a99 BAD PRIVATE_SENTINEL\r\n"));
reject!(
    malformed_id_response,
    format!("{CAPS}malformed PRIVATE_SENTINEL\r\na3 OK done\r\n")
);
reject!(
    truncated_id_response,
    format!("{CAPS}* ID (\"name\" \"PRIVATE_SENTINEL")
);

#[test]
fn literal_and_nil_values_are_consumed() {
    let (mut client, _) = session(&format!(
        "{CAPS}* ID (\"name\" {{6}}\r\nserver \"version\" NIL)\r\na3 OK done\r\na4 OK noop\r\n"
    ));
    crate::imap_identity::identify(&mut client).unwrap();
    client.noop().unwrap();
}
#[test]
fn auth_id_and_idle_are_not_extension_id() {
    let (mut client, output) =
        session("* CAPABILITY IMAP4rev1 AUTH=ID IDLE XID\r\na2 OK done\r\na3 OK noop\r\n");
    crate::imap_identity::identify(&mut client).unwrap();
    client.noop().unwrap();
    assert!(!String::from_utf8_lossy(&output.lock().unwrap()).contains(" ID "));
}

#[test]
fn capability_protocol_failures_stop_before_id_or_mailbox_commands() {
    for reply in [
        "",
        "invalid PRIVATE_SENTINEL\r\n",
        "other BAD PRIVATE_SENTINEL\r\n",
        "* CAPABILITY IMAP4rev1 ID\r\na2 OK truncated",
    ] {
        must_stop(reply);
    }
}

#[test]
fn bye_inside_id_literal_is_data_and_the_next_response_is_consumed() {
    let literal = "server\r\n* BYE PRIVATE_SENTINEL\r\n";
    let (mut client, _) = session(&format!(
        "{CAPS}* ID (\"name\" {{{}}}\r\n{literal} \"version\" NIL)\r\na3 OK done\r\na4 OK noop\r\n",
        literal.len()
    ));
    crate::imap_identity::identify(&mut client).unwrap();
    client.noop().unwrap();
}

struct FaultWire {
    input: Cursor<Vec<u8>>,
    output: Arc<Mutex<Vec<u8>>>,
    command: &'static str,
    fault: &'static str,
}
impl FaultWire {
    fn active(&self, extra: &[u8]) -> bool {
        let mut output = self.output.lock().unwrap().clone();
        output.extend_from_slice(extra);
        output
            .windows(self.command.len())
            .any(|w| w == self.command.as_bytes())
    }
    fn error(&self) -> io::Error {
        io::Error::new(
            if self.fault == "timeout" {
                io::ErrorKind::TimedOut
            } else {
                io::ErrorKind::Other
            },
            "PRIVATE_SENTINEL",
        )
    }
}
impl Read for FaultWire {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.active(&[]) {
            match self.fault {
                "read" | "timeout" => return Err(self.error()),
                "eof" => return Ok(0),
                _ => {}
            }
        }
        // Avoid preloading later stages before the injected command is written.
        let n = bytes.len().min(1);
        let read = self.input.read(&mut bytes[..n])?;
        assert!(
            read != 0,
            "reader waited beyond BYE on a still-open connection"
        );
        Ok(read)
    }
}
impl Write for FaultWire {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.fault == "write" && self.active(bytes) {
            return Err(self.error());
        }
        self.output.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.fault == "flush" && self.active(&[]) {
            return Err(self.error());
        }
        Ok(())
    }
}

#[test]
fn both_stages_stop_on_io_errors_and_bye_without_waiting_for_eof() {
    for command in ["CAPABILITY", " ID "] {
        for fault in ["read", "write", "flush", "timeout", "eof", "open_bye"] {
            let output = Arc::new(Mutex::new(Vec::new()));
            let prefix = if command == " ID " { CAPS } else { "" };
            let wire = FaultWire {
                input: Cursor::new(
                    format!("* OK ready\r\na1 OK login\r\n{prefix}* BYE PRIVATE_SENTINEL\r\n")
                        .into_bytes(),
                ),
                output: output.clone(),
                command,
                fault,
            };
            let mut client = imap::Client::new(wire);
            client.read_greeting().unwrap();
            let mut session = client
                .login("synthetic", "synthetic")
                .unwrap_or_else(|_| panic!("login"));
            let error = crate::imap_identity::identify(&mut session)
                .err()
                .expect("must fail");
            assert_eq!(error.to_string(), "IMAP client identification failed");
            assert_eq!(
                crate::sync_error::sync_error_code(&error),
                "imap_sync_failed"
            );
            assert!(!String::from_utf8_lossy(&output.lock().unwrap()).contains("EXAMINE"));
            if command == "CAPABILITY" {
                assert!(!String::from_utf8_lossy(&output.lock().unwrap()).contains(" ID "));
            }
        }
    }
}

#[test]
fn seen_never_calls_before_store_after_either_stage_bye() {
    use crate::db::RemoteEntryRef;
    use crate::imap_source::{ImapConfig, Transport, apply_set_seen};
    use std::cell::Cell;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::time::Duration;

    for stage in ["CAPABILITY", "ID"] {
        for completion in ["OK", "NO", "BAD"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let peer = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream.write_all(b"* OK ready\r\n").unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut commands = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 {
                        break;
                    }
                    let fields: Vec<_> = line.split_whitespace().collect();
                    let (tag, command) = (fields[0], fields[1]);
                    commands.push(command.to_owned());
                    let reply = if command == stage {
                        format!("* BYE PRIVATE_SENTINEL\r\n{tag} {completion} done\r\n")
                    } else if command == "CAPABILITY" {
                        format!("* CAPABILITY IMAP4rev1 ID\r\n{tag} OK done\r\n")
                    } else {
                        assert_eq!(command, "LOGIN", "mailbox command after BYE");
                        format!("{tag} OK login\r\n")
                    };
                    stream.write_all(reply.as_bytes()).unwrap();
                }
                commands
            });
            let config = ImapConfig {
                account_id: "synthetic".into(),
                host: "127.0.0.1".into(),
                port,
                username: "synthetic".into(),
                mailbox: "INBOX".into(),
                mailboxes: Vec::new(),
                transport: Transport::LocalPlaintext,
            };
            let reference = RemoteEntryRef {
                mailbox: "INBOX".into(),
                uidvalidity: 7,
                uid: 1,
            };
            let called = Cell::new(false);
            let error = apply_set_seen(&config, "synthetic", &reference, true, false, || {
                called.set(true);
                Ok(())
            })
            .err()
            .expect("must fail");
            assert_eq!(error.to_string(), "IMAP client identification failed");
            assert!(!called.get());
            let expected = if stage == "CAPABILITY" {
                vec!["LOGIN", "CAPABILITY"]
            } else {
                vec!["LOGIN", "CAPABILITY", "ID"]
            };
            assert_eq!(peer.join().unwrap(), expected);
        }
    }
}
