use heed_core::{
    content::MAX_MIME_BYTES,
    db::RemoteEntryRef,
    imap_source::{ImapConfig, Transport, fetch_message_body},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
enum Peer {
    Normal,
    AdvertisedLarge,
    LyingLiteral,
    MissingSize,
    WrongEpoch,
    WrongUid,
    Truncated,
}
fn exercise(peer: Peer) -> (Result<Vec<u8>, Box<dyn std::error::Error>>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&commands);
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream.write_all(b"* OK synthetic peer\r\n").unwrap();
        let mut input = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            match input.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => (),
            };
            seen.lock().unwrap().push(line.clone());
            let (tag, command) = line.trim_end().split_once(' ').unwrap();
            let reply = if command.starts_with("LOGIN ") {
                format!("{tag} OK login\r\n")
            } else if command == "CAPABILITY" {
                format!("* CAPABILITY IMAP4rev1\r\n{tag} OK capabilities\r\n")
            } else if command.starts_with("EXAMINE ") {
                format!(
                    "* 1 EXISTS\r\n* OK [UIDVALIDITY {}] epoch\r\n{tag} OK [READ-ONLY] examined\r\n",
                    if matches!(peer, Peer::WrongEpoch) {
                        10
                    } else {
                        9
                    }
                )
            } else if command.contains("RFC822.SIZE") {
                if matches!(peer, Peer::MissingSize) {
                    format!("* 1 FETCH (UID 3)\r\n{tag} OK fetched\r\n")
                } else {
                    format!(
                        "* 1 FETCH (UID 3 RFC822.SIZE {})\r\n{tag} OK fetched\r\n",
                        if matches!(peer, Peer::AdvertisedLarge) {
                            MAX_MIME_BYTES + 1
                        } else {
                            b"Content-Type: text/plain\r\n\r\nbody".len()
                                + usize::from(matches!(peer, Peer::Truncated))
                        }
                    )
                }
            } else if command.contains("BODY.PEEK[]") {
                if matches!(peer, Peer::LyingLiteral) {
                    // The peer ignores the requested range and never sends a newline in its literal.
                    stream
                        .write_all(
                            format!("* 1 FETCH (UID 3 BODY[]<0> {{{}}}\r\n", MAX_MIME_BYTES * 8)
                                .as_bytes(),
                        )
                        .unwrap();
                    let bytes = vec![b'x'; 65536];
                    for _ in 0..(MAX_MIME_BYTES / 65536 + 3) {
                        if stream.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    break;
                }
                let raw = b"Content-Type: text/plain\r\n\r\nbody";
                format!(
                    "* 1 FETCH (UID {} BODY[]<0> {{{}}}\r\n{})\r\n{tag} OK fetched\r\n",
                    if matches!(peer, Peer::WrongUid) { 4 } else { 3 },
                    raw.len(),
                    String::from_utf8_lossy(raw)
                )
            } else if command == "LOGOUT" {
                let _ =
                    stream.write_all(format!("* BYE closing\r\n{tag} OK logout\r\n").as_bytes());
                break;
            } else {
                panic!("unexpected command: {command}")
            };
            if stream.write_all(reply.as_bytes()).is_err() {
                break;
            }
        }
    });
    let config = ImapConfig {
        account_id: "test".into(),
        host: "127.0.0.1".into(),
        port,
        username: "test".into(),
        mailbox: "INBOX".into(),
        mailboxes: Vec::new(),
        transport: Transport::LocalPlaintext,
    };
    let started = Instant::now();
    let result = fetch_message_body(
        &config,
        "synthetic",
        &RemoteEntryRef {
            mailbox: "INBOX".into(),
            uidvalidity: 9,
            uid: 3,
        },
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    server.join().unwrap();
    let observed = commands.lock().unwrap().clone();
    (result, observed)
}

#[test]
fn actual_imap_peek_checks_size_epoch_uid_and_bounds_a_lying_peer() {
    for peer in [
        Peer::Normal,
        Peer::AdvertisedLarge,
        Peer::LyingLiteral,
        Peer::MissingSize,
        Peer::WrongEpoch,
        Peer::WrongUid,
        Peer::Truncated,
    ] {
        let (result, commands) = exercise(peer);
        if matches!(peer, Peer::Normal) {
            assert_eq!(result.unwrap(), b"Content-Type: text/plain\r\n\r\nbody")
        } else {
            let error = result.unwrap_err();
            if matches!(peer, Peer::LyingLiteral | Peer::AdvertisedLarge) {
                assert_eq!(
                    error
                        .downcast_ref::<heed_core::error::CoreError>()
                        .unwrap()
                        .code(),
                    "CONTENT_TOO_LARGE"
                );
            }
        }
        assert!(
            commands.iter().all(|c| !c.contains(" SELECT ")
                && !c.contains(" STORE ")
                && !c.contains("BODY[]")),
            "{commands:?}"
        );
        if matches!(
            peer,
            Peer::AdvertisedLarge | Peer::MissingSize | Peer::WrongEpoch
        ) {
            assert!(commands.iter().all(|c| !c.contains("BODY.PEEK")));
        }
        if matches!(peer, Peer::Normal | Peer::LyingLiteral | Peer::WrongUid) {
            assert!(
                commands
                    .iter()
                    .any(|c| c.contains(&format!("BODY.PEEK[]<0.{}>", MAX_MIME_BYTES + 1)))
            );
        }
    }
}

#[test]
fn receive_budget_also_bounds_unterminated_greetings() {
    struct Wire(std::io::Cursor<Vec<u8>>);
    impl Read for Wire {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Write for Wire {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut client = imap::Client::new(Wire(std::io::Cursor::new(vec![b'x'; 1024 * 1024])));
    client.set_response_limit(1024);
    assert!(
        client
            .read_greeting()
            .unwrap_err()
            .to_string()
            .contains("byte budget")
    );
}
