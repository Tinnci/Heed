//! Pure IMAP IDLE, CONDSTORE, and QRESYNC protocol helpers.
//!
//! No network I/O lives here; transport adapters use these builders and parsers
//! so sync negotiation and quoting stay strictly tested and injection-safe.

use crate::imap_source::SyncCapabilities;
use std::io::{self, BufRead, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Qresync,
    Condstore,
    UidScan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdleEvent {
    Exists(u32),
    Expunge(u32),
    FlagsChanged,
    Bye(String),
    Timeout,
    NoChange,
}

/// Selects the strongest incremental sync mode supported by both server and stored state.
pub fn choose_sync_mode(caps: &SyncCapabilities, has_stored_modseq: bool) -> SyncMode {
    if caps.qresync && has_stored_modseq {
        SyncMode::Qresync
    } else if caps.condstore && has_stored_modseq {
        SyncMode::Condstore
    } else {
        SyncMode::UidScan
    }
}

/// Escapes an IMAP mailbox name as a quoted string, rejecting CR/LF/NUL control characters.
pub fn quote_imap_mailbox(mailbox: &str) -> Result<String, &'static str> {
    if mailbox.is_empty() || mailbox.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err("mailbox name must be non-empty and free of CR/LF/NUL");
    }
    let mut escaped = String::with_capacity(mailbox.len() + 2);
    escaped.push('"');
    for ch in mailbox.chars() {
        if ch == '\\' || ch == '"' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('"');
    Ok(escaped)
}

/// Builds a compact RFC 3501 UID set string (e.g. `1:3,7`) from unsorted UIDs.
pub fn format_uid_set(uids: &[u32]) -> Result<String, &'static str> {
    if uids.is_empty() {
        return Err("uid set must not be empty");
    }
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted[0] == 0 {
        return Err("IMAP UID must be >= 1");
    }
    let mut parts = Vec::new();
    let mut start = sorted[0];
    let mut end = sorted[0];
    for &uid in &sorted[1..] {
        if uid == end + 1 {
            end = uid;
        } else {
            parts.push(if start == end {
                start.to_string()
            } else {
                format!("{start}:{end}")
            });
            start = uid;
            end = uid;
        }
    }
    parts.push(if start == end {
        start.to_string()
    } else {
        format!("{start}:{end}")
    });
    Ok(parts.join(","))
}

/// Builds a CONDSTORE `UID FETCH` command asking only for flags changed since `since_modseq`.
pub fn build_condstore_fetch_command(
    uids: &[u32],
    since_modseq: u64,
) -> Result<String, &'static str> {
    let set = format_uid_set(uids)?;
    Ok(format!(
        "UID FETCH {set} (FLAGS) (CHANGEDSINCE {since_modseq})"
    ))
}

/// Builds a QRESYNC `SELECT` command using persisted `uidvalidity` and `modseq`.
pub fn build_qresync_select_command(
    mailbox: &str,
    uidvalidity: u32,
    modseq: u64,
) -> Result<String, &'static str> {
    if uidvalidity == 0 {
        return Err("UIDVALIDITY must be >= 1 for QRESYNC");
    }
    let quoted = quote_imap_mailbox(mailbox)?;
    Ok(format!(
        "SELECT {quoted} (QRESYNC ({uidvalidity} {modseq}))"
    ))
}

/// Parses untagged IMAP lines received while idling into the highest-priority wakeup event.
pub fn parse_idle_events(lines: &[&str]) -> Vec<IdleEvent> {
    let mut events = Vec::new();
    for raw in lines {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("* ") else {
            continue;
        };
        if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case("BYE") {
            let reason = &rest[3..];
            if reason.is_empty() || reason.starts_with(char::is_whitespace) {
                events.push(IdleEvent::Bye(reason.trim().to_string()));
                continue;
            }
        }
        let mut tokens = rest.split_whitespace();
        let (Some(first), Some(second)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        if let Ok(num) = first.parse::<u32>() {
            if second.eq_ignore_ascii_case("EXISTS") {
                events.push(IdleEvent::Exists(num));
            } else if second.eq_ignore_ascii_case("EXPUNGE") {
                events.push(IdleEvent::Expunge(num));
            } else if second.eq_ignore_ascii_case("FETCH") {
                events.push(IdleEvent::FlagsChanged);
            }
        }
    }
    events
}

/// Executes one RFC 2177 `IDLE` cycle on a buffered IMAP stream and cleanly sends `DONE`.
///
/// Enforces `max_lines` to prevent unbounded reads and surfaces tagged `NO`/`BAD` rejections.
pub fn run_idle_once<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    tag: &str,
) -> io::Result<Vec<IdleEvent>> {
    run_idle_once_bounded(reader, writer, tag, 256)
}

const MAX_IDLE_LINE_BYTES: usize = 16 * 1024;

pub fn run_idle_once_bounded<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    tag: &str,
    max_lines: usize,
) -> io::Result<Vec<IdleEvent>> {
    write!(writer, "{tag} IDLE\r\n")?;
    writer.flush()?;
    let mut events = Vec::new();
    let mut sent_done = false;
    let mut saw_eof = false;
    let mut line = String::new();
    let tag_prefix = format!("{tag} ");
    for _ in 0..max_lines {
        line.clear();
        let n = reader
            .by_ref()
            .take((MAX_IDLE_LINE_BYTES + 1) as u64)
            .read_line(&mut line)?;
        if n == 0 {
            saw_eof = true;
            break;
        }
        if n > MAX_IDLE_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IDLE response line exceeded byte limit",
            ));
        }
        let trimmed = line.trim();
        if trimmed.starts_with('+') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(&tag_prefix) {
            let status = rest.split_whitespace().next().unwrap_or("");
            if status.eq_ignore_ascii_case("NO") || status.eq_ignore_ascii_case("BAD") {
                return Err(io::Error::other(format!("IDLE rejected: {trimmed}")));
            }
            return Ok(events);
        }
        let parsed = parse_idle_events(&[trimmed]);
        if !parsed.is_empty() {
            events.extend(parsed);
            if !sent_done {
                writer.write_all(b"DONE\r\n")?;
                writer.flush()?;
                sent_done = true;
            }
        }
    }
    if !sent_done {
        if !saw_eof {
            writer.write_all(b"DONE\r\n")?;
            writer.flush()?;
        }
        events.push(IdleEvent::Timeout);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn runs_single_idle_cycle_and_sends_done() {
        let server = b"+ idling\r\n* 12 EXISTS\r\nA9 OK IDLE terminated\r\n";
        let mut reader = Cursor::new(&server[..]);
        let mut sent = Vec::new();
        let events = run_idle_once(&mut reader, &mut sent, "A9").unwrap();
        assert_eq!(events, vec![IdleEvent::Exists(12)]);
        assert_eq!(String::from_utf8(sent).unwrap(), "A9 IDLE\r\nDONE\r\n");
    }

    #[test]
    fn idle_handles_multiple_events_rejection_and_line_limit() {
        let multi = b"+ idling\r\n* 12 EXISTS\r\n* 3 EXPUNGE\r\nA1 OK done\r\n";
        let mut sent = Vec::new();
        let events = run_idle_once(&mut Cursor::new(&multi[..]), &mut sent, "A1").unwrap();
        assert_eq!(events, vec![IdleEvent::Exists(12), IdleEvent::Expunge(3)]);
        assert_eq!(String::from_utf8(sent).unwrap(), "A1 IDLE\r\nDONE\r\n");

        let rejected = b"A2 NO IDLE not supported\r\n";
        let err =
            run_idle_once(&mut Cursor::new(&rejected[..]), &mut Vec::new(), "A2").unwrap_err();
        assert!(err.to_string().contains("IDLE rejected"));

        let noisy = b"+ idling\r\n+ keepalive\r\n+ keepalive\r\n";
        let mut sent_limit = Vec::new();
        let capped =
            run_idle_once_bounded(&mut Cursor::new(&noisy[..]), &mut sent_limit, "A3", 2).unwrap();
        assert_eq!(capped, vec![IdleEvent::Timeout]);
        assert_eq!(
            String::from_utf8(sent_limit).unwrap(),
            "A3 IDLE\r\nDONE\r\n"
        );

        let eof = b"+ idling\r\n";
        let mut sent_eof = Vec::new();
        let eof_events = run_idle_once(&mut Cursor::new(&eof[..]), &mut sent_eof, "A4").unwrap();
        assert_eq!(eof_events, vec![IdleEvent::Timeout]);
        assert_eq!(String::from_utf8(sent_eof).unwrap(), "A4 IDLE\r\n");

        let overlong = vec![b'x'; MAX_IDLE_LINE_BYTES + 8];
        let err =
            run_idle_once(&mut Cursor::new(&overlong[..]), &mut Vec::new(), "A5").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn parses_case_insensitive_bye_event() {
        let events = parse_idle_events(&["* bye server maintenance"]);
        assert_eq!(events, vec![IdleEvent::Bye("server maintenance".into())]);
    }

    #[test]
    fn selects_strongest_sync_mode_with_stored_modseq() {
        let qresync_caps = SyncCapabilities::from_capabilities(&[
            "IMAP4rev1".into(),
            "CONDSTORE".into(),
            "QRESYNC".into(),
        ]);
        assert_eq!(choose_sync_mode(&qresync_caps, true), SyncMode::Qresync);
        assert_eq!(choose_sync_mode(&qresync_caps, false), SyncMode::UidScan);

        let cond_caps = SyncCapabilities::from_capabilities(&["CONDSTORE".into()]);
        assert_eq!(choose_sync_mode(&cond_caps, true), SyncMode::Condstore);
    }

    #[test]
    fn builds_safe_condstore_and_qresync_commands() {
        assert_eq!(
            build_condstore_fetch_command(&[5, 2, 1, 3, 2], 42).unwrap(),
            "UID FETCH 1:3,5 (FLAGS) (CHANGEDSINCE 42)"
        );
        assert_eq!(
            build_qresync_select_command(r#"Archive\2026"#, 99, 1000).unwrap(),
            r#"SELECT "Archive\\2026" (QRESYNC (99 1000))"#
        );
        assert!(quote_imap_mailbox("INBOX\r\nLOGOUT").is_err());
        assert!(build_qresync_select_command("INBOX", 0, 10).is_err());
        assert!(format_uid_set(&[0, 1]).is_err());
    }

    #[test]
    fn parses_untagged_idle_notifications() {
        let events = parse_idle_events(&[
            "+ idling",
            "* 42 EXISTS",
            "* 7 EXPUNGE",
            "* 10 FETCH (FLAGS (\\Seen))",
            "* BYE server shutting down",
        ]);
        assert_eq!(
            events,
            vec![
                IdleEvent::Exists(42),
                IdleEvent::Expunge(7),
                IdleEvent::FlagsChanged,
                IdleEvent::Bye("server shutting down".into()),
            ]
        );
    }
}
