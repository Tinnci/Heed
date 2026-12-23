//! Minimal RFC 2971 identity; no account or device information leaves this helper.
use std::io::{self, Read, Write};

use imap::{Session, types::Capabilities};
use imap_proto::Capability;

const ID_COMMAND: &str = concat!(
    "ID (\"name\" \"Heed\" \"version\" \"",
    env!("CARGO_PKG_VERSION"),
    "\")"
);

fn failed() -> io::Error {
    io::Error::other("IMAP client identification failed")
}

pub(crate) fn identify<T: Read + Write>(
    session: &mut Session<T>,
) -> io::Result<Option<Capabilities>> {
    let capabilities = match session.capabilities() {
        Ok(value) => value,
        Err(imap::Error::No(_) | imap::Error::Bad(_)) => return Ok(None),
        Err(_) => return Err(failed()),
    };
    with_capabilities(session, &capabilities)?;
    Ok(Some(capabilities))
}

fn with_capabilities<T: Read + Write>(
    session: &mut Session<T>,
    capabilities: &Capabilities,
) -> io::Result<()> {
    if capabilities
        .iter()
        .any(|value| matches!(value, Capability::Atom(name) if name.eq_ignore_ascii_case("ID")))
    {
        match session.run_command_and_check_ok(ID_COMMAND) {
            Ok(()) | Err(imap::Error::No(_) | imap::Error::Bad(_)) => {}
            Err(_) => return Err(failed()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    struct Wire {
        input: Cursor<Vec<u8>>,
        output: Arc<Mutex<Vec<u8>>>,
    }
    impl Read for Wire {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.input.read(buffer)
        }
    }
    impl Write for Wire {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.output.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn session(replies: &str) -> (Session<Wire>, Arc<Mutex<Vec<u8>>>) {
        let output = Arc::new(Mutex::new(Vec::new()));
        let wire = Wire {
            input: Cursor::new(format!("* OK ready\r\na1 OK logged in\r\n{replies}").into_bytes()),
            output: output.clone(),
        };
        let mut client = imap::Client::new(wire);
        client.read_greeting().unwrap();
        (
            client
                .login("synthetic", "test")
                .unwrap_or_else(|_| panic!("test login failed")),
            output,
        )
    }

    #[test]
    fn identity_is_minimal_and_optional_with_responses_consumed() {
        for capability in ["ID", "id", "Id"] {
            for response in [
                "* ID NIL\r\na3 OK done\r\n",
                "* ID (\"name\" \"server\")\r\na3 OK done\r\n",
                "a3 NO private-text\r\n",
                "a3 BAD private-text\r\n",
            ] {
                let (mut session, output) = session(&format!(
                    "* CAPABILITY IMAP4rev1 {capability}\r\na2 OK done\r\n{response}a4 OK noop\r\n"
                ));
                identify(&mut session).unwrap();
                session.noop().unwrap();
                assert_eq!(
                    String::from_utf8(output.lock().unwrap().clone()).unwrap(),
                    format!(
                        "a1 LOGIN \"synthetic\" \"test\"\r\na2 CAPABILITY\r\na3 {ID_COMMAND}\r\na4 NOOP\r\n"
                    )
                );
            }
        }
    }

    #[test]
    fn absent_id_or_tagged_capability_refusal_preserves_baseline() {
        for reply in [
            "* CAPABILITY IMAP4rev1 IDLE\r\na2 OK done\r\n",
            "a2 NO private-text\r\n",
            "a2 BAD private-text\r\n",
        ] {
            let (mut session, output) = session(&format!("{reply}a3 OK noop\r\n"));
            identify(&mut session).unwrap();
            session.noop().unwrap();
            assert!(
                !String::from_utf8(output.lock().unwrap().clone())
                    .unwrap()
                    .contains(" ID ")
            );
        }
    }

    #[test]
    fn incomplete_negotiation_stops_with_a_redacted_generic_failure() {
        for reply in [
            "",
            "* BYE private-text\r\n",
            "* CAPABILITY IMAP4rev1 ID\r\na2 OK done\r\n",
            "* CAPABILITY IMAP4rev1 ID\r\na2 OK done\r\n* BYE private-text\r\n",
        ] {
            let (mut session, _) = session(reply);
            let error = identify(&mut session)
                .err()
                .expect("identification must fail");
            assert_eq!(error.to_string(), "IMAP client identification failed");
            assert_eq!(
                crate::sync_error::sync_error_code(&error),
                "imap_sync_failed"
            );
        }
    }
}
