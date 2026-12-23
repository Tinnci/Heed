//! Opt-in native client against independent loopback Python/OpenSSL peers.
use super::*;
use serde::Deserialize;
use std::{fs, path::Path};

#[derive(Deserialize)]
struct Case {
    transport: String,
    fault: String,
    port: u16,
}

// Test diagnostics only. Keep localized TLS text out of reports; fail closed on
// unrecognized errors rather than counting every handshake error as rejection.
fn failure_category(error: &(dyn Error + 'static)) -> &'static str {
    if crate::remote_work::failure(error)
        == Some(crate::remote_work::RemoteFailure::DeadlineExceeded)
    {
        return "timeout";
    }
    if let Some(imap) = error.downcast_ref::<imap::Error>() {
        // This pinned imap version implements deprecated cause(), not source().
        match imap {
            imap::Error::StartTlsNotAvailable => return "starttls_unavailable",
            imap::Error::Io(io) => return failure_category(io),
            imap::Error::ConnectionLost => return "eof",
            _ => {}
        }
    }
    if let Some(native_tls::HandshakeError::<TcpStream>::WouldBlock(_)) =
        error.downcast_ref::<native_tls::HandshakeError<TcpStream>>()
    {
        return "timeout";
    }
    #[cfg(target_os = "windows")]
    if let Some(native_tls::HandshakeError::<TcpStream>::Failure(tls)) =
        error.downcast_ref::<native_tls::HandshakeError<TcpStream>>()
    {
        // native-tls's Schannel wrapper forwards io::Error::source(), hiding the
        // io error itself. Its Debug delegates to std::io::Error; extract only
        // the numeric code, never compare localized Windows message text.
        let debug = format!("{tls:?}");
        let code = debug
            .split_once("Os { code: ")
            .and_then(|(_, rest)| rest.split(',').next())
            .and_then(|code| code.parse::<i32>().ok());
        match code.map(|code| code as u32) {
            Some(0x800b0109 | 0x800b010a | 0x80090325) => return "certificate_untrusted",
            Some(0x800b010f | 0x80090322) => return "certificate_name",
            Some(10060 | 10035) => return "timeout",
            _ => {}
        }
    }
    let mut source = Some(error);
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<io::Error>() {
            // Schannel exposes the certificate policy HRESULT as an io error.
            match io.raw_os_error().map(|code| code as u32) {
                Some(0x800b0109 | 0x800b010a | 0x80090325) => return "certificate_untrusted",
                Some(0x800b010f | 0x80090322) => return "certificate_name",
                _ => {}
            }
            return match io.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "timeout",
                io::ErrorKind::UnexpectedEof => "eof",
                io::ErrorKind::InvalidData => "invalid_response",
                _ => "io_other",
            };
        }
        source = cause.source();
    }
    // native-tls does not expose OpenSSL's X509VerifyResult publicly. Its
    // stable OpenSSL reason plus the verified fixture and peer stage identify
    // these two cases; no platform-localized full-message equality is required.
    #[cfg(target_os = "linux")]
    if let Some(native_tls::HandshakeError::<TcpStream>::Failure(tls)) =
        error.downcast_ref::<native_tls::HandshakeError<TcpStream>>()
    {
        let reason = tls.to_string();
        if reason.contains("certificate verify failed") {
            if reason.contains("IP address mismatch") || reason.contains("hostname mismatch") {
                return "certificate_name";
            }
            if reason.contains("unable to get local issuer certificate")
                || reason.contains("self-signed certificate in certificate chain")
            {
                return "certificate_untrusted";
            }
        }
    }
    "other"
}

#[test]
#[ignore = "requires fresh TLS fixtures and local peers; run scripts/test-native-transport.py"]
fn native_socket_tls_contract() {
    assert_eq!(
        std::env::var("HEED_TRANSPORT_TEST_OPT_IN").as_deref(),
        Ok("1")
    );
    let directory =
        std::env::var_os("HEED_TRANSPORT_TEST_CERTIFICATES").expect("test fixture directory");
    let certificate = fs::read(Path::new(&directory).join("ca.pem")).unwrap();
    let cases: Vec<Case> =
        serde_json::from_str(&std::env::var("HEED_TRANSPORT_TEST_CASES").unwrap()).unwrap();
    assert_eq!(cases.len(), 16);
    for case in cases {
        let mode = match case.transport.as_str() {
            "Plain" => ConnectionMode::Plaintext,
            "Tls" => ConnectionMode::Tls,
            "StartTls" => ConnectionMode::StartTls,
            _ => panic!("unknown fixture transport"),
        };
        let timeout = Duration::from_millis(700);
        let start = Instant::now();
        let result = if case.fault == "Untrusted" || case.transport == "Plain" {
            // The normal production entry must reject this disposable CA.
            connect("127.0.0.1", case.port, mode, timeout)
        } else {
            let mut builder = native_tls::TlsConnector::builder();
            builder.add_root_certificate(native_tls::Certificate::from_pem(&certificate).unwrap());
            let connector = builder.build().unwrap();
            connect_with_tls("127.0.0.1", case.port, mode, timeout, |tcp| {
                Ok(Box::new(connector.connect("127.0.0.1", tcp)?) as Connection)
            })
        };
        let category = match result {
            Ok(mut client) if client.greeting_read => match client.capabilities() {
                Ok(_) => "success",
                Err(_) => "following_command_failed",
            },
            Ok(_) => "greeting_not_read",
            Err(error) => failure_category(error.as_ref()),
        };
        let elapsed = start.elapsed();
        let expected = match case.fault.as_str() {
            "None" => "success",
            "Untrusted" => "certificate_untrusted",
            "WrongHostname" => "certificate_name",
            "MissingStartTls" => "starttls_unavailable",
            "RejectedStartTls" => "invalid_response",
            _ => "timeout",
        };
        let passed = category == expected
            && (expected != "timeout"
                || (elapsed >= Duration::from_millis(500) && elapsed < Duration::from_secs(5)));
        println!(
            "transport_result={}",
            serde_json::json!({"case":format!("{}/{}", case.transport, case.fault),
                "elapsed_ms":elapsed.as_millis(), "category":category,
                "expected_category":expected, "passed":passed})
        );
        assert!(passed, "transport category or timeout contract failed");
    }
    println!("native_transport_cases=16 system_trust_modified=false");
}

#[test]
fn unrelated_errors_are_not_certificate_rejections() {
    for (kind, expected) in [
        (io::ErrorKind::UnexpectedEof, "eof"),
        (io::ErrorKind::ConnectionRefused, "io_other"),
        (io::ErrorKind::TimedOut, "timeout"),
    ] {
        assert_eq!(failure_category(&io::Error::from(kind)), expected);
        assert_eq!(
            failure_category(&imap::Error::Io(io::Error::from(kind))),
            expected
        );
    }
}

#[test]
fn trickling_greeting_cannot_extend_the_operation_and_cancellation_closes_socket() {
    use std::{io::Write, net::TcpListener, sync::mpsc};
    for cancel in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (connected, observed) = mpsc::channel();
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            connected.send(()).unwrap();
            // Always make progress before the per-read timeout, never finish a line.
            while stream.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let control = RemoteControl::new(Duration::from_millis(250));
        let token = control.clone();
        let cancellation = std::thread::spawn(move || {
            observed.recv_timeout(Duration::from_secs(1)).unwrap();
            if cancel {
                token.cancel();
            }
        });
        let start = Instant::now();
        let error = match connect_controlled(
            "127.0.0.1",
            port,
            ConnectionMode::Plaintext,
            Duration::from_secs(5),
            &control,
        ) {
            Err(error) => error,
            Ok(_) => panic!("unfinished greeting accepted"),
        };
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(
            crate::remote_work::failure(error.as_ref()),
            Some(if cancel {
                crate::remote_work::RemoteFailure::Cancelled
            } else {
                crate::remote_work::RemoteFailure::DeadlineExceeded
            })
        );
        cancellation.join().unwrap();
        peer.join().unwrap();
    }
}

#[test]
fn implicit_and_starttls_handshakes_can_be_cancelled_before_a_server_hello() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        sync::mpsc,
    };
    for starttls in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (connected, observed) = mpsc::channel();
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            if starttls {
                stream.write_all(b"* OK synthetic\r\n").unwrap();
                let mut input = BufReader::new(stream.try_clone().unwrap());
                let mut command = String::new();
                input.read_line(&mut command).unwrap();
                let tag = command.split_whitespace().next().unwrap();
                stream
                    .write_all(
                        format!("* CAPABILITY IMAP4rev1 STARTTLS\r\n{tag} OK done\r\n").as_bytes(),
                    )
                    .unwrap();
                command.clear();
                input.read_line(&mut command).unwrap();
                assert_eq!(command, "heed_starttls STARTTLS\r\n");
                stream.write_all(b"heed_starttls OK upgrade\r\n").unwrap();
            }
            let mut bytes = [0; 4096];
            assert!(
                stream.read(&mut bytes).unwrap() > 0,
                "client hello required"
            );
            connected.send(()).unwrap();
            while let Ok(n) = stream.read(&mut bytes) {
                if n == 0 {
                    break;
                }
            }
        });
        let control = RemoteControl::new(Duration::from_secs(5));
        let token = control.clone();
        let cancellation = std::thread::spawn(move || {
            observed.recv_timeout(Duration::from_secs(2)).unwrap();
            token.cancel();
        });
        let start = Instant::now();
        let error = match connect_controlled(
            "127.0.0.1",
            port,
            if starttls {
                ConnectionMode::StartTls
            } else {
                ConnectionMode::Tls
            },
            Duration::from_secs(5),
            &control,
        ) {
            Err(error) => error,
            Ok(_) => panic!("stalled TLS accepted"),
        };
        assert_eq!(
            crate::remote_work::failure(error.as_ref()),
            Some(crate::remote_work::RemoteFailure::Cancelled)
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        cancellation.join().unwrap();
        peer.join().unwrap();
    }
}
