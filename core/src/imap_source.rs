use std::cell::RefCell;
use std::collections::HashSet;
use std::error::Error;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imap::{ConnectionMode, Session};
use imap_proto::{Capability, NameAttribute};
use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};

use crate::db::{Database, RemoteEntryRef};
use crate::model::{FixtureEntry, SyncReport};
use crate::remote_work::{RemoteControl, configured_timeout};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn default_control(maximum: u64) -> Result<RemoteControl> {
    Ok(RemoteControl::new(configured_timeout(
        Duration::from_secs(maximum),
    )?))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    ImplicitTls,
    StartTls,
    LocalPlaintext,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImapConfig {
    pub account_id: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub mailbox: String,
    #[serde(default)]
    pub mailboxes: Vec<String>,
    pub transport: Transport,
}

/// Returns deduplicated, trimmed, non-empty mailbox names starting with `config.mailbox`
/// followed by any extra entries in `config.mailboxes` (preserving order).
pub fn effective_mailboxes(config: &ImapConfig) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for candidate in std::iter::once(&config.mailbox).chain(config.mailboxes.iter()) {
        let name = candidate.trim();
        if !name.is_empty() && seen.insert(name.to_owned()) {
            result.push(name.to_owned());
        }
    }
    result
}

/// Returns selectable mailbox names advertising `\Sent`, `\Drafts`, or `\Archive`
/// (excluding `\NoSelect`), sorted and deduplicated.
pub fn discover_sync_mailboxes(probe: &ImapProbe) -> Vec<String> {
    let mut found = Vec::new();
    for mailbox in &probe.mailboxes {
        let selectable = !mailbox
            .attributes
            .iter()
            .any(|attr| attr.eq_ignore_ascii_case("\\NoSelect"));
        let is_special = mailbox.attributes.iter().any(|attr| {
            attr.eq_ignore_ascii_case("\\Sent")
                || attr.eq_ignore_ascii_case("\\Drafts")
                || attr.eq_ignore_ascii_case("\\Archive")
        });
        let name = mailbox.name.trim();
        if selectable && is_special && !name.is_empty() {
            found.push(name.to_owned());
        }
    }
    found.sort();
    found.dedup();
    found
}

#[derive(Debug, Clone, Serialize)]
pub struct MailboxProbe {
    pub name: String,
    pub delimiter: Option<String>,
    pub attributes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveStrategy {
    NativeMove,
    CopyExpungeUidplus,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncCapabilities {
    pub native_move: bool,
    pub uidplus: bool,
    pub condstore: bool,
    pub qresync: bool,
    pub idle: bool,
    pub special_use: bool,
    pub move_strategy: MoveStrategy,
}

impl SyncCapabilities {
    /// Derives sync and move support solely from server-advertised CAPABILITY tokens.
    pub fn from_capabilities(capabilities: &[String]) -> Self {
        let has = |token: &str| {
            capabilities
                .iter()
                .any(|value| value.eq_ignore_ascii_case(token))
        };
        let native_move = has("MOVE");
        let uidplus = has("UIDPLUS");
        let move_strategy = if native_move {
            MoveStrategy::NativeMove
        } else if uidplus {
            MoveStrategy::CopyExpungeUidplus
        } else {
            MoveStrategy::Unsupported
        };
        Self {
            native_move,
            uidplus,
            condstore: has("CONDSTORE"),
            qresync: has("QRESYNC"),
            idle: has("IDLE"),
            special_use: has("SPECIAL-USE"),
            move_strategy,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ImapProbe {
    pub account_id: String,
    pub capabilities: Vec<String>,
    pub mailboxes: Vec<MailboxProbe>,
    pub selected_mailbox: String,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highest_modseq: Option<u64>,
    pub sync_mode: String,
    pub idle_supported: bool,
    pub move_strategy: MoveStrategy,
}

impl ImapProbe {
    pub fn sync_capabilities(&self) -> SyncCapabilities {
        SyncCapabilities::from_capabilities(&self.capabilities)
    }

    /// Returns the single selectable mailbox advertising `\Archive`, if unambiguous.
    pub fn archive_mailbox(&self) -> Option<&MailboxProbe> {
        let mut matches = self.mailboxes.iter().filter(|mailbox| {
            let selectable = !mailbox
                .attributes
                .iter()
                .any(|attr| attr.eq_ignore_ascii_case("\\NoSelect"));
            selectable
                && mailbox
                    .attributes
                    .iter()
                    .any(|attr| attr.eq_ignore_ascii_case("\\Archive"))
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            None
        } else {
            Some(first)
        }
    }
}

/// Reports capabilities after authentication, LIST results and the selected
/// mailbox epoch. This is read-only and makes no assumptions from server brand.
pub fn probe_imap(config: &ImapConfig, password: &str) -> Result<ImapProbe> {
    let control = default_control(300)?;
    control.result(probe_imap_inner(config, password, &control))
}
fn probe_imap_inner(
    config: &ImapConfig,
    password: &str,
    control: &RemoteControl,
) -> Result<ImapProbe> {
    if config.account_id.is_empty() || config.username.is_empty() || config.mailbox.is_empty() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "missing IMAP config field").into(),
        );
    }
    let mode = connection_mode(config)?;
    let client = connect_for_commands(config, mode, control)?;
    let mut session = client
        .login(&config.username, password)
        .map_err(|(error, _)| crate::sync_error::login_failure(error))?;
    let capabilities = crate::imap_identity::identify(&mut session)?;
    let mut capability_names = capabilities
        .iter()
        .flat_map(|capabilities| capabilities.iter())
        .map(|value| match value {
            Capability::Imap4rev1 => "IMAP4rev1".to_owned(),
            Capability::Auth(name) => format!("AUTH={name}"),
            Capability::Atom(name) => name.to_string(),
        })
        .collect::<Vec<_>>();
    capability_names.sort_unstable();
    let names = session.list(None, Some("\"*\""))?;
    let mut mailboxes = names
        .iter()
        .map(|name| {
            let mut attributes = name
                .attributes()
                .iter()
                .map(|value| match value {
                    NameAttribute::NoInferiors => "\\NoInferiors".to_owned(),
                    NameAttribute::NoSelect => "\\NoSelect".to_owned(),
                    NameAttribute::Marked => "\\Marked".to_owned(),
                    NameAttribute::Unmarked => "\\Unmarked".to_owned(),
                    NameAttribute::All => "\\All".to_owned(),
                    NameAttribute::Archive => "\\Archive".to_owned(),
                    NameAttribute::Drafts => "\\Drafts".to_owned(),
                    NameAttribute::Flagged => "\\Flagged".to_owned(),
                    NameAttribute::Junk => "\\Junk".to_owned(),
                    NameAttribute::Sent => "\\Sent".to_owned(),
                    NameAttribute::Trash => "\\Trash".to_owned(),
                    NameAttribute::Extension(value) => value.to_string(),
                    _ => format!("{value:?}"),
                })
                .collect::<Vec<_>>();
            attributes.sort_unstable();
            MailboxProbe {
                name: name.name().to_owned(),
                delimiter: name.delimiter().map(str::to_owned),
                attributes,
            }
        })
        .collect::<Vec<_>>();
    mailboxes.sort_by(|a, b| a.name.cmp(&b.name));
    let mailbox = session.examine(&config.mailbox)?;
    let _ = session.logout();
    let sync_caps = SyncCapabilities::from_capabilities(&capability_names);
    let sync_mode = match crate::imap_sync_proto::choose_sync_mode(
        &sync_caps,
        mailbox.highest_mod_seq.is_some(),
    ) {
        crate::imap_sync_proto::SyncMode::Qresync => "qresync",
        crate::imap_sync_proto::SyncMode::Condstore => "condstore",
        crate::imap_sync_proto::SyncMode::UidScan => "uid_scan",
    }
    .to_owned();
    Ok(ImapProbe {
        account_id: config.account_id.clone(),
        capabilities: capability_names,
        mailboxes,
        selected_mailbox: config.mailbox.clone(),
        uidvalidity: mailbox.uid_validity,
        uidnext: mailbox.uid_next,
        highest_modseq: mailbox.highest_mod_seq,
        sync_mode,
        idle_supported: sync_caps.idle,
        move_strategy: sync_caps.move_strategy,
    })
}

/// Bound socket reads/writes before greeting/TLS I/O and share one TCP
/// connection budget across resolved addresses within the operation deadline.
pub(crate) fn connect_for_commands(
    config: &ImapConfig,
    mode: ConnectionMode,
    control: &RemoteControl,
) -> Result<imap::Client<imap::Connection>> {
    let timeout = configured_read_timeout()?;
    crate::imap_transport::connect_controlled(&config.host, config.port, mode, timeout, control)
}

pub fn configured_read_timeout() -> Result<Duration> {
    let seconds = std::env::var("HEED_IMAP_READ_TIMEOUT_SECONDS")
        .ok()
        .map(|value| value.parse::<u64>())
        .transpose()
        .map_err(|_| crate::error::CoreError::InvalidArgument("invalid IMAP read timeout".into()))?
        .unwrap_or(30);
    if !(1..=300).contains(&seconds) {
        return Err(crate::error::CoreError::InvalidArgument(
            "IMAP read timeout must be 1..300 seconds".into(),
        )
        .into());
    }
    Ok(Duration::from_secs(seconds))
}

pub(crate) fn connection_mode(config: &ImapConfig) -> Result<ConnectionMode> {
    Ok(match config.transport {
        Transport::ImplicitTls => ConnectionMode::Tls,
        Transport::StartTls => ConnectionMode::StartTls,
        Transport::LocalPlaintext => {
            if !matches!(config.host.as_str(), "localhost" | "127.0.0.1" | "::1") {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "plaintext IMAP is restricted to loopback test servers",
                )
                .into());
            }
            ConnectionMode::Plaintext
        }
    })
}

/// Fetch and reconcile complete pages through the synchronization application service.
pub fn scan_mailbox(
    config: &ImapConfig,
    password: &str,
    database: &mut Database,
) -> Result<SyncReport> {
    let control = default_control(300)?;
    let store = crate::sync_store::DirectSyncStore {
        database: RefCell::new(database),
        control: &control,
    };
    Ok(crate::sync_service::scan(
        &store,
        &ImapSyncRemote {
            config,
            password,
            control: &control,
        },
        scope(config),
    )?)
}
pub fn sync_incremental(
    config: &ImapConfig,
    password: &str,
    database: &mut Database,
) -> Result<SyncReport> {
    let control = default_control(300)?;
    let store = crate::sync_store::DirectSyncStore {
        database: RefCell::new(database),
        control: &control,
    };
    Ok(crate::sync_service::incremental(
        &store,
        &ImapSyncRemote {
            config,
            password,
            control: &control,
        },
        scope(config),
    )?)
}
pub fn sync_incremental_shared(
    config: &ImapConfig,
    password: &str,
    database: &Arc<Mutex<Database>>,
) -> Result<SyncReport> {
    let control = default_control(300)?;
    sync_incremental_shared_controlled(config, password, database, &control)
}
pub fn sync_incremental_shared_controlled(
    config: &ImapConfig,
    password: &str,
    database: &Arc<Mutex<Database>>,
    control: &RemoteControl,
) -> Result<SyncReport> {
    let store = crate::sync_store::SharedSyncStore { database, control };
    Ok(crate::sync_service::incremental(
        &store,
        &ImapSyncRemote {
            config,
            password,
            control,
        },
        scope(config),
    )?)
}
fn scope(config: &ImapConfig) -> crate::sync_service::MailboxScope<'_> {
    crate::sync_service::MailboxScope {
        account: &config.account_id,
        mailbox: &config.mailbox,
    }
}
pub struct ImapSyncRemote<'a> {
    pub config: &'a ImapConfig,
    pub password: &'a str,
    pub control: &'a RemoteControl,
}
struct ImapMailbox<'a> {
    session: Session<imap::Connection>,
    observation: crate::sync_service::MailboxObservation,
    control: &'a RemoteControl,
}
fn finish_imap_timer<T>(
    timer: crate::runtime_metrics::Timer,
    control: &RemoteControl,
    result: Result<T>,
) -> Result<T> {
    use crate::remote_work::RemoteFailure;
    use crate::runtime_metrics::Outcome;
    let outcome = match (&result, control.check()) {
        (Ok(_), _) => Outcome::Ok,
        (Err(_), Err(RemoteFailure::DeadlineExceeded)) => Outcome::Timeout,
        (Err(_), Err(RemoteFailure::Cancelled)) => Outcome::Cancelled,
        (Err(_), _) => Outcome::Err,
    };
    timer.finish(outcome);
    result
}

impl crate::sync_service::MailboxRemote for ImapSyncRemote<'_> {
    fn open(&self) -> crate::execution::Result<impl crate::sync_service::MailboxSession> {
        let timer = crate::runtime_metrics::Timer::track("imap_open");
        let result: Result<_> = (|| {
            if self.config.account_id.is_empty()
                || self.config.mailbox.is_empty()
                || self.config.username.is_empty()
            {
                return Err(crate::error::CoreError::InvalidArgument(
                    "missing IMAP config field".into(),
                )
                .into());
            }
            let client =
                connect_for_commands(self.config, connection_mode(self.config)?, self.control)?;
            let mut session = client
                .login(&self.config.username, self.password)
                .map_err(|(e, _)| crate::sync_error::login_failure(e))?;
            crate::imap_identity::identify(&mut session)?;
            let mailbox = session.examine(&self.config.mailbox)?;
            let validity = mailbox.uid_validity.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "server omitted UIDVALIDITY")
            })?;
            Ok(ImapMailbox {
                session,
                observation: crate::sync_service::MailboxObservation {
                    uidvalidity: validity,
                    uidnext: mailbox.uid_next,
                    highest_modseq: mailbox.highest_mod_seq,
                },
                control: self.control,
            })
        })();
        finish_imap_timer(timer, self.control, result)
            .map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
}
impl crate::sync_service::MailboxSession for ImapMailbox<'_> {
    fn observation(&self) -> crate::sync_service::MailboxObservation {
        self.observation
    }
    fn search(
        &mut self,
        range: Option<crate::sync_service::UidRange>,
    ) -> crate::execution::Result<Vec<u32>> {
        let result: Result<_> = (|| {
            let query =
                range.map_or_else(|| "ALL".into(), |r| format!("UID {}:{}", r.first, r.last));
            let mut uids: Vec<u32> = self.session.uid_search(query)?.into_iter().collect();
            if range.is_some_and(|r| uids.iter().any(|u| *u < r.first || *u > r.last)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "UID SEARCH returned out-of-range UID",
                )
                .into());
            }
            uids.sort_unstable();
            Ok(uids)
        })();
        result.map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
    fn headers(&mut self, uids: &[u32]) -> crate::execution::Result<Vec<FixtureEntry>> {
        fetch_headers(&mut self.session, uids, &MessageParser::default())
            .map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
    fn flags(&mut self, uids: &[u32]) -> crate::execution::Result<Vec<(u32, Vec<String>)>> {
        fetch_flags(&mut self.session, uids)
            .map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
    fn close(&mut self) {
        let _ = self.session.logout();
    }
}

const HEADER_FETCH_QUERY: &str = "(UID FLAGS INTERNALDATE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT MESSAGE-ID IN-REPLY-TO REFERENCES)])";

fn normalize_msg_id(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches('<').trim_end_matches('>');
    (s.len() <= 998
        && s.contains('@')
        && !s
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>'))
    .then(|| s.to_owned())
}

fn extract_header_id_list(value: &mail_parser::HeaderValue<'_>) -> Vec<String> {
    if let Some(list) = value.as_text_list() {
        list.iter().filter_map(|s| normalize_msg_id(s)).collect()
    } else {
        value
            .as_text()
            .and_then(normalize_msg_id)
            .into_iter()
            .collect()
    }
}

/// Recovers raw unencoded GBK/GB18030 MIME header bytes when `mail-parser`
/// (with `full_encoding`) still emits replacement characters (`\u{FFFD}`) for
/// missing RFC 2047 labels.
pub fn decode_header_fallback(parsed_value: &str, raw_header: &[u8], header_name: &[u8]) -> String {
    if !parsed_value.contains('\u{FFFD}') {
        return parsed_value.to_owned();
    }
    let Some(raw_bytes) = extract_raw_header_bytes(raw_header, header_name) else {
        return parsed_value.to_owned();
    };
    if raw_bytes.is_ascii() || raw_bytes.windows(2).any(|w| w == b"=?") {
        return parsed_value.to_owned();
    }
    let (decoded, _, had_errors) = encoding_rs::GB18030.decode(&raw_bytes);
    let cleaned = decoded.trim_end_matches(&['\r', '\n'][..]).to_owned();
    let orig_bad = parsed_value.chars().filter(|c| *c == '\u{FFFD}').count();
    let new_bad = cleaned.chars().filter(|c| *c == '\u{FFFD}').count();
    if !cleaned.is_empty() && (!had_errors || new_bad < orig_bad) {
        return cleaned;
    }
    parsed_value.to_owned()
}

fn extract_raw_header_bytes(raw_header: &[u8], header_name: &[u8]) -> Option<Vec<u8>> {
    let mut lines = raw_header.split(|b| *b == b'\n');
    while let Some(line) = lines.next() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.len() >= header_name.len()
            && line[..header_name.len()].eq_ignore_ascii_case(header_name)
        {
            let mut value = line[header_name.len()..].trim_ascii_start().to_vec();
            for cont in lines.by_ref() {
                let cont = cont.strip_suffix(b"\r").unwrap_or(cont);
                if cont.starts_with(b" ") || cont.starts_with(b"\t") {
                    value.push(b' ');
                    value.extend_from_slice(cont.trim_ascii());
                } else {
                    break;
                }
            }
            return Some(value);
        }
    }
    None
}

fn extract_thread_headers(parsed: &mail_parser::Message<'_>) -> (Option<String>, Option<String>) {
    let in_reply_to = extract_header_id_list(parsed.in_reply_to())
        .into_iter()
        .next();
    let mut refs = extract_header_id_list(parsed.references());
    if refs.len() > 32 {
        let first = refs[0].clone();
        refs = refs.split_off(refs.len() - 31);
        refs.insert(0, first);
    }
    let references_json = (!refs.is_empty()).then(|| serde_json::to_string(&refs).unwrap());
    (in_reply_to, references_json)
}

fn fetch_headers_into<T: Read + Write>(
    session: &mut Session<T>,
    chunk: &[u32],
    parser: &MessageParser,
    entries: &mut Vec<FixtureEntry>,
    received: &mut HashSet<u32>,
) -> Result<()> {
    let set = crate::imap_sync_proto::format_uid_set(chunk)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    let fetches = session.uid_fetch(set, HEADER_FETCH_QUERY)?;
    for fetched in fetches.iter() {
        let uid = fetched.uid.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "UID FETCH response omitted UID")
        })?;
        if chunk.binary_search(&uid).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UID FETCH response contained unexpected UID",
            )
            .into());
        }
        if !received.insert(uid) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UID FETCH response repeated UID",
            )
            .into());
        }
        // imap-proto parses HEADER.FIELDS (...) into MessageSection::Header case-insensitively.
        let header = fetched.header().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "UID FETCH response omitted header",
            )
        })?;
        let (sender, subject, rfc_message_id, in_reply_to, references_json) =
            if header.iter().all(u8::is_ascii_whitespace) {
                (String::new(), String::new(), None, None, None)
            } else {
                let parsed = parser.parse(header).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "could not parse message header")
                })?;
                let sender = parsed
                    .from()
                    .and_then(|address| address.first())
                    .map(|address| match (address.name(), address.address()) {
                        (Some(name), Some(email)) => format!("{name} <{email}>"),
                        (_, Some(email)) => email.to_owned(),
                        _ => String::new(),
                    })
                    .unwrap_or_default();
                let (in_reply_to, references_json) = extract_thread_headers(&parsed);
                let raw_subject = parsed.subject().unwrap_or_default();
                let subject = decode_header_fallback(raw_subject, header, b"subject:");
                (
                    sender,
                    subject,
                    parsed.message_id().map(str::to_owned),
                    in_reply_to,
                    references_json,
                )
            };
        entries.push(FixtureEntry {
            uid: u64::from(uid),
            internal_date: fetched.internal_date().map_or(0, |date| date.timestamp()),
            sender,
            subject,
            rfc_message_id,
            in_reply_to,
            references_json,
            flags: fetched
                .flags()
                .iter()
                .map(ToString::to_string)
                .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))
                .collect(),
            body: None,
        });
    }
    Ok(())
}

fn confirm_missing_uids<T: Read + Write>(
    session: &mut Session<T>,
    chunk: &[u32],
    received: &HashSet<u32>,
) -> Result<Vec<u32>> {
    let missing: Vec<u32> = chunk
        .iter()
        .copied()
        .filter(|uid| !received.contains(uid))
        .collect();
    let missing_set = crate::imap_sync_proto::format_uid_set(&missing)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    let mut still_present: Vec<u32> = session
        .uid_search(format!("UID {missing_set}"))?
        .into_iter()
        .filter(|uid| missing.binary_search(uid).is_ok())
        .collect();
    still_present.sort_unstable();
    still_present.dedup();
    Ok(still_present)
}

fn fetch_headers<T: Read + Write>(
    session: &mut Session<T>,
    chunk: &[u32],
    parser: &MessageParser,
) -> Result<Vec<FixtureEntry>> {
    let mut entries = Vec::with_capacity(chunk.len());
    let mut received = HashSet::with_capacity(chunk.len());
    fetch_headers_into(session, chunk, parser, &mut entries, &mut received)?;
    // A UID may disappear between SEARCH and FETCH, but an incomplete reply
    // cannot prove deletion. Confirm missing UIDs with UID SEARCH and retry any
    // still-live UIDs once before failing this interval.
    if received.len() != chunk.len() {
        let still_present = confirm_missing_uids(session, chunk, &received)?;
        if !still_present.is_empty() {
            let before = received.len();
            fetch_headers_into(session, &still_present, parser, &mut entries, &mut received)?;
            if received.len() - before != still_present.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "UID FETCH response omitted live UID",
                )
                .into());
            }
        }
    }
    Ok(entries)
}

fn fetch_flags_into<T: Read + Write>(
    session: &mut Session<T>,
    chunk: &[u32],
    entries: &mut Vec<(u32, Vec<String>)>,
    received: &mut HashSet<u32>,
) -> Result<()> {
    let set = crate::imap_sync_proto::format_uid_set(chunk)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    let fetches = session.uid_fetch(set, "(UID FLAGS)")?;
    for fetched in fetches.iter() {
        let uid = fetched.uid.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "UID FETCH response omitted UID")
        })?;
        if chunk.binary_search(&uid).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UID FETCH response contained unexpected UID",
            )
            .into());
        }
        if !received.insert(uid) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UID FETCH response repeated UID",
            )
            .into());
        }
        let flags = fetched
            .flags()
            .iter()
            .map(ToString::to_string)
            .filter(|flag| !flag.eq_ignore_ascii_case("\\Recent"))
            .collect();
        entries.push((uid, flags));
    }
    Ok(())
}

fn fetch_flags<T: Read + Write>(
    session: &mut Session<T>,
    chunk: &[u32],
) -> Result<Vec<(u32, Vec<String>)>> {
    let mut entries = Vec::with_capacity(chunk.len());
    let mut received = HashSet::with_capacity(chunk.len());
    fetch_flags_into(session, chunk, &mut entries, &mut received)?;
    if received.len() != chunk.len() {
        let still_present = confirm_missing_uids(session, chunk, &received)?;
        if !still_present.is_empty() {
            let before = received.len();
            fetch_flags_into(session, &still_present, &mut entries, &mut received)?;
            if received.len() - before != still_present.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "UID FETCH response omitted live UID",
                )
                .into());
            }
        }
    }
    Ok(entries)
}

/// Fetches one complete MIME message without setting the IMAP Seen flag.
pub fn fetch_message_body(
    config: &ImapConfig,
    password: &str,
    reference: &RemoteEntryRef,
) -> Result<Vec<u8>> {
    let control = default_control(20)?;
    fetch_message_body_controlled(config, password, reference, &control)
}
pub fn fetch_message_body_controlled(
    config: &ImapConfig,
    password: &str,
    reference: &RemoteEntryRef,
    control: &RemoteControl,
) -> Result<Vec<u8>> {
    let timer = crate::runtime_metrics::Timer::track("imap_fetch_body");
    let result = control.result(fetch_message_body_inner(
        config, password, reference, control,
    ));
    finish_imap_timer(timer, control, result)
}

fn fetch_body_on_session<T: Read + Write>(
    session: &mut Session<T>,
    uid: u32,
    max_message_bytes: Option<usize>,
) -> Result<Vec<u8>> {
    let max_mime = max_message_bytes.map_or(crate::content::MAX_MIME_BYTES, |limit| {
        limit.min(crate::content::MAX_MIME_BYTES)
    });
    let bounded_error = |error: imap::Error| -> Box<dyn Error> {
        if matches!(&error, imap::Error::Io(io) if io.get_ref().is_some_and(|source| source.is::<imap::error::ResponseLimitExceeded>()))
        {
            crate::error::CoreError::ContentTooLarge.into()
        } else {
            error.into()
        }
    };
    session.set_response_limit(65536);
    let sizes = session
        .uid_fetch(uid.to_string(), "(UID RFC822.SIZE)")
        .map_err(bounded_error)?;
    let size = sizes
        .iter()
        .find(|item| item.uid == Some(uid))
        .and_then(|item| item.size)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "server omitted message size"))?;
    if size as usize > max_mime {
        return Err(crate::error::CoreError::ContentTooLarge.into());
    }
    // Ask for at most budget+1; the parser-side budget also handles a noncompliant peer.
    session.set_response_limit(max_mime + 65536);
    let fetches = session
        .uid_fetch(
            uid.to_string(),
            format!("(UID BODY.PEEK[]<0.{}>)", max_mime + 1),
        )
        .map_err(bounded_error)?;
    let fetched = fetches
        .iter()
        .find(|item| item.uid == Some(uid))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "message UID no longer exists"))?;
    let raw = fetched
        .body()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "server omitted message body"))?
        .to_vec();
    if raw.len() > max_mime {
        return Err(crate::error::CoreError::ContentTooLarge.into());
    }
    if raw.len() != size as usize {
        return Err(crate::error::CoreError::ContentChanged.into());
    }
    Ok(raw)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedTextPart {
    pub part_path: String,
    pub subtype: String,
    pub encoding: String,
    pub charset: Option<String>,
}

fn is_attachment(common: &imap_proto::BodyContentCommon<'_>) -> bool {
    common
        .disposition
        .as_ref()
        .is_some_and(|disp| disp.ty.eq_ignore_ascii_case("attachment"))
}

fn param_value(params: &imap_proto::BodyParams<'_>, name: &str) -> Option<String> {
    params.as_ref()?.iter().find_map(|(k, v)| {
        k.eq_ignore_ascii_case(name)
            .then(|| v.trim().to_owned())
            .filter(|s| !s.is_empty())
    })
}

fn encoding_name(encoding: &imap_proto::ContentEncoding<'_>) -> String {
    match encoding {
        imap_proto::ContentEncoding::SevenBit => "7bit".to_owned(),
        imap_proto::ContentEncoding::EightBit => "8bit".to_owned(),
        imap_proto::ContentEncoding::Binary => "binary".to_owned(),
        imap_proto::ContentEncoding::Base64 => "base64".to_owned(),
        imap_proto::ContentEncoding::QuotedPrintable => "quoted-printable".to_owned(),
        imap_proto::ContentEncoding::Other(s) => s.to_ascii_lowercase(),
    }
}

fn collect_text_parts(
    bs: &imap_proto::BodyStructure<'_>,
    path: Option<String>,
    plain: &mut Option<SelectedTextPart>,
    html: &mut Option<SelectedTextPart>,
) {
    match bs {
        imap_proto::BodyStructure::Text { common, other, .. } => {
            if is_attachment(common) || !common.ty.ty.eq_ignore_ascii_case("text") {
                return;
            }
            let subtype = common.ty.subtype.to_ascii_lowercase();
            let candidate = SelectedTextPart {
                part_path: path.unwrap_or_else(|| "1".to_owned()),
                subtype: subtype.clone(),
                encoding: encoding_name(&other.transfer_encoding),
                charset: param_value(&common.ty.params, "charset"),
            };
            if subtype == "plain" && plain.is_none() {
                *plain = Some(candidate);
            } else if subtype == "html" && html.is_none() {
                *html = Some(candidate);
            }
        }
        imap_proto::BodyStructure::Multipart { common, bodies, .. } => {
            if is_attachment(common) {
                return;
            }
            for (idx, child) in bodies.iter().enumerate() {
                let child_path = match &path {
                    Some(prefix) => format!("{prefix}.{}", idx + 1),
                    None => (idx + 1).to_string(),
                };
                collect_text_parts(child, Some(child_path), plain, html);
            }
        }
        imap_proto::BodyStructure::Basic { .. } | imap_proto::BodyStructure::Message { .. } => {}
    }
}

/// Selects the best non-attachment text part (`text/plain` preferred over `text/html`).
pub fn select_text_part(bs: &imap_proto::BodyStructure<'_>) -> Option<SelectedTextPart> {
    let mut plain = None;
    let mut html = None;
    collect_text_parts(bs, None, &mut plain, &mut html);
    plain.or(html)
}

/// Strips HTML tags/scripts/styles and decodes common entities into searchable plain text.
pub fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after_lt = &rest[lt + 1..];
        let Some(gt) = after_lt.find('>') else {
            break;
        };
        let tag_raw = after_lt[..gt].trim();
        let tag_name = tag_raw
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        rest = &after_lt[gt + 1..];
        if !tag_raw.starts_with('/') && matches!(tag_name.as_str(), "script" | "style") {
            let end_needle = format!("</{tag_name}");
            let lower_rest = rest.to_ascii_lowercase();
            if let Some(pos) = lower_rest.find(&end_needle) {
                if let Some(end_gt) = rest[pos..].find('>') {
                    rest = &rest[pos + end_gt + 1..];
                } else {
                    rest = "";
                }
            } else {
                rest = "";
            }
            continue;
        }
        if matches!(
            tag_name.as_str(),
            "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3"
        ) && !out.ends_with('\n')
            && !out.is_empty()
        {
            out.push('\n');
        }
    }
    out.push_str(rest);
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decodes a fetched MIME text part's transfer encoding and charset via `mail-parser`.
pub fn decode_text_part_bytes(raw: &[u8], part: &SelectedTextPart) -> String {
    let subtype = if part.subtype == "html" {
        "html"
    } else {
        "plain"
    };
    let charset = part
        .charset
        .as_deref()
        .map(|c| format!("; charset=\"{}\"", c.replace('"', "")))
        .unwrap_or_default();
    let header = format!(
        "Content-Type: text/{subtype}{charset}\r\nContent-Transfer-Encoding: {}\r\n\r\n",
        part.encoding
    );
    let mut synthetic = Vec::with_capacity(header.len() + raw.len());
    synthetic.extend_from_slice(header.as_bytes());
    synthetic.extend_from_slice(raw);
    let decoded = MessageParser::default()
        .parse(&synthetic)
        .and_then(|msg| {
            if subtype == "html" {
                msg.body_html(0).map(|s| s.into_owned())
            } else {
                msg.body_text(0).map(|s| s.into_owned())
            }
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned());
    if subtype == "html" {
        strip_html_tags(&decoded)
    } else {
        decoded
    }
}

fn fetch_text_part_fallback<T: Read + Write>(
    session: &mut Session<T>,
    uid: u32,
    max_part_bytes: usize,
) -> Result<(Option<String>, Option<String>, Option<(String, usize)>)> {
    session.set_response_limit(256 * 1024);
    let meta = session.uid_fetch(
        uid.to_string(),
        "(UID BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (IN-REPLY-TO REFERENCES)])",
    )?;
    let Some(fetched) = meta.iter().find(|item| item.uid == Some(uid)) else {
        return Ok((None, None, None));
    };
    let (in_reply_to, references_json) = fetched
        .header()
        .and_then(|hdr| MessageParser::default().parse(hdr))
        .map(|msg| extract_thread_headers(&msg))
        .unwrap_or((None, None));
    let Some(part) = fetched.bodystructure().and_then(select_text_part) else {
        return Ok((in_reply_to, references_json, None));
    };
    session.set_response_limit(max_part_bytes + 65536);
    let query = format!(
        "(UID BODY.PEEK[{}]<0.{}>)",
        part.part_path,
        max_part_bytes + 1
    );
    let part_fetches = session.uid_fetch(uid.to_string(), query)?;
    let Some(part_item) = part_fetches.iter().find(|item| item.uid == Some(uid)) else {
        return Ok((in_reply_to, references_json, None));
    };
    let Some(raw) = part_item.body().or_else(|| part_item.text()).or_else(|| {
        let nums = part
            .part_path
            .split('.')
            .filter_map(|s| s.parse::<u32>().ok())
            .collect::<Vec<_>>();
        let sp = imap_proto::SectionPath::Part(nums, None);
        part_item.section(&sp)
    }) else {
        return Ok((in_reply_to, references_json, None));
    };
    if raw.len() > max_part_bytes {
        return Ok((in_reply_to, references_json, None));
    }
    let text = decode_text_part_bytes(raw, &part);
    Ok((in_reply_to, references_json, Some((text, raw.len()))))
}

#[derive(Debug, Clone)]
pub struct ThreadHeaderBackfillSummary {
    pub requested: usize,
    pub updated: usize,
    pub skipped: usize,
}

const THREAD_HEADER_FETCH_QUERY: &str =
    "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID IN-REPLY-TO REFERENCES)])";

/// Fetches threading headers (`In-Reply-To`, `References`) in chunks of 100 over
/// a single read-only EXAMINE session without downloading bodies or attachments.
pub fn fetch_thread_headers_batch(
    config: &ImapConfig,
    password: &str,
    items: &[(String, RemoteEntryRef)],
    mut on_headers: impl FnMut(&str, Option<&str>, Option<&str>) -> Result<bool>,
) -> Result<ThreadHeaderBackfillSummary> {
    let control = default_control(300)?;
    let timer = crate::runtime_metrics::Timer::track("imap_backfill_headers");
    let result = control.result((|| -> Result<ThreadHeaderBackfillSummary> {
        let mut summary = ThreadHeaderBackfillSummary {
            requested: items.len(),
            updated: 0,
            skipped: 0,
        };
        if items.is_empty() {
            return Ok(summary);
        }
        let mode = connection_mode(config)?;
        let client = connect_for_commands(config, mode, &control)?;
        let mut session = client
            .login(&config.username, password)
            .map_err(|(error, _)| crate::sync_error::login_failure(error))?;
        crate::imap_identity::identify(&mut session)?;
        let mailbox = session.examine(&config.mailbox)?;
        let live_validity = mailbox.uid_validity.map(u64::from);
        let parser = MessageParser::default();

        let mut by_uid = std::collections::HashMap::<u32, &str>::new();
        let mut uids = Vec::with_capacity(items.len());
        for (entry_id, reference) in items {
            if config.mailbox != reference.mailbox || live_validity != Some(reference.uidvalidity) {
                summary.skipped += 1;
                continue;
            }
            let Ok(uid) = u32::try_from(reference.uid) else {
                summary.skipped += 1;
                continue;
            };
            if by_uid.insert(uid, entry_id.as_str()).is_none() {
                uids.push(uid);
            }
        }
        uids.sort_unstable();
        for chunk in uids.chunks(100) {
            if control.check().is_err() {
                break;
            }
            let set = crate::imap_sync_proto::format_uid_set(chunk)
                .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
            let fetches = session.uid_fetch(set, THREAD_HEADER_FETCH_QUERY)?;
            let mut seen = HashSet::with_capacity(chunk.len());
            for fetched in fetches.iter() {
                let Some(uid) = fetched.uid else {
                    continue;
                };
                if chunk.binary_search(&uid).is_err() || !seen.insert(uid) {
                    continue;
                }
                let Some(entry_id) = by_uid.get(&uid) else {
                    continue;
                };
                let Some(raw_header) = fetched.header() else {
                    summary.skipped += 1;
                    continue;
                };
                let (irt, refs) = if raw_header.iter().all(u8::is_ascii_whitespace) {
                    (None, None)
                } else {
                    parser
                        .parse(raw_header)
                        .map(|msg| extract_thread_headers(&msg))
                        .unwrap_or((None, None))
                };
                // Mark standalone root emails with "[]" so backfill_header_candidates
                // does not re-select them forever on subsequent runs.
                let refs_val = if irt.is_none() && refs.is_none() {
                    Some("[]")
                } else {
                    refs.as_deref()
                };
                if on_headers(entry_id, irt.as_deref(), refs_val)? {
                    summary.updated += 1;
                }
            }
            for uid in chunk {
                if !seen.contains(uid) {
                    summary.skipped += 1;
                }
            }
        }
        let _ = session.logout();
        Ok(summary)
    })());
    finish_imap_timer(timer, &control, result)
}

const REPAIR_HEADER_FETCH_QUERY: &str = "(UID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT)])";

/// Re-fetches `FROM`/`SUBJECT` headers in chunks of 100 over one read-only
/// `EXAMINE` session and applies GB18030 fallback decoding to repair legacy
/// U+FFFD replacement characters without touching bodies or `\Seen`.
pub fn repair_headers_batch(
    config: &ImapConfig,
    password: &str,
    items: &[(String, RemoteEntryRef)],
    mut on_repaired: impl FnMut(&str, Option<&str>, Option<&str>) -> Result<bool>,
) -> Result<ThreadHeaderBackfillSummary> {
    let mut summary = ThreadHeaderBackfillSummary {
        requested: items.len(),
        updated: 0,
        skipped: 0,
    };
    if items.is_empty() {
        return Ok(summary);
    }
    let timer = crate::runtime_metrics::Timer::track("imap_repair_headers");
    let control = default_control(300)?;
    let result = control.result((|| {
        if config.account_id.is_empty() || config.username.is_empty() || config.mailbox.is_empty() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "missing IMAP config field").into(),
            );
        }
        let mode = connection_mode(config)?;
        let client = connect_for_commands(config, mode, &control)?;
        let mut session = client
            .login(&config.username, password)
            .map_err(|(error, _)| crate::sync_error::login_failure(error))?;
        let mailbox = session.examine(&config.mailbox)?;
        let live_validity = mailbox.uid_validity.map(u64::from);
        let parser = MessageParser::default();

        let mut by_uid = std::collections::HashMap::<u32, &str>::new();
        let mut uids = Vec::with_capacity(items.len());
        for (entry_id, reference) in items {
            if config.mailbox != reference.mailbox || live_validity != Some(reference.uidvalidity) {
                summary.skipped += 1;
                continue;
            }
            let Ok(uid) = u32::try_from(reference.uid) else {
                summary.skipped += 1;
                continue;
            };
            if by_uid.insert(uid, entry_id.as_str()).is_none() {
                uids.push(uid);
            }
        }
        uids.sort_unstable();
        for chunk in uids.chunks(100) {
            if control.check().is_err() {
                break;
            }
            let set = crate::imap_sync_proto::format_uid_set(chunk)
                .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
            let fetches = session.uid_fetch(set, REPAIR_HEADER_FETCH_QUERY)?;
            let mut seen = HashSet::with_capacity(chunk.len());
            for fetched in fetches.iter() {
                let Some(uid) = fetched.uid else {
                    continue;
                };
                if chunk.binary_search(&uid).is_err() || !seen.insert(uid) {
                    continue;
                }
                let Some(entry_id) = by_uid.get(&uid) else {
                    continue;
                };
                let Some(raw_header) = fetched.header() else {
                    summary.skipped += 1;
                    continue;
                };
                let Some(parsed) = parser.parse(raw_header) else {
                    summary.skipped += 1;
                    continue;
                };
                let raw_subject = parsed.subject().unwrap_or_default();
                let subject = decode_header_fallback(raw_subject, raw_header, b"subject:");
                let subject_opt =
                    (!subject.is_empty() && subject != raw_subject).then_some(subject.as_str());
                let raw_sender = parsed
                    .from()
                    .and_then(|address| address.first())
                    .map(|address| match (address.name(), address.address()) {
                        (Some(name), Some(email)) => format!("{name} <{email}>"),
                        (_, Some(email)) => email.to_owned(),
                        _ => String::new(),
                    })
                    .unwrap_or_default();
                let sender = decode_header_fallback(&raw_sender, raw_header, b"from:");
                let sender_opt =
                    (!sender.is_empty() && sender != raw_sender).then_some(sender.as_str());
                if subject_opt.is_none() && sender_opt.is_none() {
                    summary.skipped += 1;
                    continue;
                }
                if on_repaired(entry_id, subject_opt, sender_opt)? {
                    summary.updated += 1;
                }
            }
            for uid in chunk {
                if !seen.contains(uid) {
                    summary.skipped += 1;
                }
            }
        }
        let _ = session.logout();
        Ok(summary)
    })());
    finish_imap_timer(timer, &control, result)
}

#[derive(Debug, Clone)]
pub struct BodyBackfillSummary {
    pub requested: usize,
    pub fetched: usize,
    pub text_only_fetched: usize,
    pub skipped: usize,
    pub skipped_oversized: usize,
    pub bytes: usize,
    pub stopped_reason: &'static str,
}

/// Fetches multiple missing MIME bodies over a single read-only EXAMINE session
/// using `BODY.PEEK[]` (or `BODYSTRUCTURE` + text-part `BODY.PEEK[<part>]` when
/// full `RFC822.SIZE` exceeds `max_message_bytes`), stopping cleanly on limit,
/// byte budget, or deadline.
#[allow(clippy::too_many_arguments)]
pub fn fetch_message_bodies_batch(
    config: &ImapConfig,
    password: &str,
    items: &[(String, RemoteEntryRef)],
    max_bytes: usize,
    max_message_bytes: Option<usize>,
    control: Option<&RemoteControl>,
    mut on_message: impl FnMut(&str, &RemoteEntryRef, Vec<u8>) -> Result<()>,
    mut on_text_only: impl FnMut(&str, &str, Option<&str>, Option<&str>) -> Result<()>,
) -> Result<BodyBackfillSummary> {
    let owned_control;
    let control = match control {
        Some(control) => control,
        None => {
            owned_control = default_control(300)?;
            &owned_control
        }
    };
    let timer = crate::runtime_metrics::Timer::track("imap_backfill_bodies");
    let result = control.result((|| -> Result<BodyBackfillSummary> {
        let mut summary = BodyBackfillSummary {
            requested: items.len(),
            fetched: 0,
            text_only_fetched: 0,
            skipped: 0,
            skipped_oversized: 0,
            bytes: 0,
            stopped_reason: "completed",
        };
        if items.is_empty() {
            return Ok(summary);
        }
        let mode = connection_mode(config)?;
        let client = connect_for_commands(config, mode, control)?;
        let mut session = client
            .login(&config.username, password)
            .map_err(|(error, _)| crate::sync_error::login_failure(error))?;
        crate::imap_identity::identify(&mut session)?;
        let mailbox = session.examine(&config.mailbox)?;
        let live_validity = mailbox.uid_validity.map(u64::from);
        let text_part_cap = max_message_bytes.unwrap_or(512 * 1024);
        for (entry_id, reference) in items {
            if summary.bytes >= max_bytes {
                summary.stopped_reason = "max_bytes";
                break;
            }
            match control.remaining() {
                Ok(rem) if rem >= Duration::from_secs(2) => {}
                _ => {
                    summary.stopped_reason = "deadline";
                    break;
                }
            }
            if config.mailbox != reference.mailbox || live_validity != Some(reference.uidvalidity) {
                summary.skipped += 1;
                continue;
            }
            let Ok(uid) = u32::try_from(reference.uid) else {
                summary.skipped += 1;
                continue;
            };
            let raw = match fetch_body_on_session(&mut session, uid, max_message_bytes) {
                Ok(raw) => raw,
                Err(err) => {
                    if control.check().is_err() {
                        summary.stopped_reason = "deadline";
                        break;
                    }
                    if matches!(
                        err.downcast_ref::<crate::error::CoreError>(),
                        Some(crate::error::CoreError::ContentTooLarge)
                    ) {
                        match fetch_text_part_fallback(&mut session, uid, text_part_cap) {
                            Ok((irt, refs, Some((text, raw_len)))) => {
                                if summary.bytes > 0
                                    && summary.bytes.saturating_add(raw_len) > max_bytes
                                {
                                    summary.stopped_reason = "max_bytes";
                                    break;
                                }
                                on_text_only(entry_id, &text, irt.as_deref(), refs.as_deref())?;
                                summary.text_only_fetched += 1;
                                summary.bytes = summary.bytes.saturating_add(raw_len);
                                continue;
                            }
                            Ok((irt, refs, None)) => {
                                if irt.is_some() || refs.is_some() {
                                    let _ =
                                        on_text_only(entry_id, "", irt.as_deref(), refs.as_deref());
                                }
                                summary.skipped += 1;
                                summary.skipped_oversized += 1;
                                continue;
                            }
                            Err(_) => {
                                if control.check().is_err() {
                                    summary.stopped_reason = "deadline";
                                    break;
                                }
                                summary.skipped += 1;
                                summary.skipped_oversized += 1;
                                continue;
                            }
                        }
                    }
                    if matches!(
                        err.downcast_ref::<crate::error::CoreError>(),
                        Some(crate::error::CoreError::ContentChanged)
                    ) || err
                        .downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
                    {
                        summary.skipped += 1;
                        continue;
                    }
                    return Err(err);
                }
            };
            if summary.bytes > 0 && summary.bytes.saturating_add(raw.len()) > max_bytes {
                summary.stopped_reason = "max_bytes";
                break;
            }
            let raw_len = raw.len();
            on_message(entry_id, reference, raw)?;
            summary.fetched += 1;
            summary.bytes = summary.bytes.saturating_add(raw_len);
        }
        let _ = session.logout();
        Ok(summary)
    })());
    finish_imap_timer(timer, control, result)
}

fn fetch_message_body_inner(
    config: &ImapConfig,
    password: &str,
    reference: &RemoteEntryRef,
    control: &RemoteControl,
) -> Result<Vec<u8>> {
    if config.mailbox != reference.mailbox {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "config mailbox does not match entry",
        )
        .into());
    }
    let mode = connection_mode(config)?;
    let client = connect_for_commands(config, mode, control)?;
    let mut session = client
        .login(&config.username, password)
        .map_err(|(error, _)| crate::sync_error::login_failure(error))?;
    crate::imap_identity::identify(&mut session)?;
    let mailbox = session.examine(&reference.mailbox)?;
    if mailbox.uid_validity.map(u64::from) != Some(reference.uidvalidity) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "mailbox UIDVALIDITY changed; synchronize before fetching",
        )
        .into());
    }
    let uid = u32::try_from(reference.uid)?;
    let raw = fetch_body_on_session(&mut session, uid, None)?;
    let _ = session.logout();
    Ok(raw)
}

pub enum SetSeenOutcome {
    Confirmed(Vec<String>),
    Conflict,
    OutcomeUnknown,
}

/// Applies one queued desired Seen state, verifying the target UID and reading flags back.
/// An uncertain prior STORE is never blindly repeated.
pub fn apply_set_seen(
    config: &ImapConfig,
    password: &str,
    reference: &RemoteEntryRef,
    desired_seen: bool,
    was_uncertain: bool,
    before_store: impl FnOnce() -> Result<()>,
) -> Result<SetSeenOutcome> {
    let control = default_control(20)?;
    apply_set_seen_controlled(
        config,
        password,
        reference,
        desired_seen,
        was_uncertain,
        &control,
        before_store,
    )
}
pub fn apply_set_seen_controlled(
    config: &ImapConfig,
    password: &str,
    reference: &RemoteEntryRef,
    desired_seen: bool,
    was_uncertain: bool,
    control: &RemoteControl,
    before_store: impl FnOnce() -> Result<()>,
) -> Result<SetSeenOutcome> {
    let timer = crate::runtime_metrics::Timer::track("imap_set_seen");
    let result = control.result(apply_set_seen_inner(
        config,
        password,
        reference,
        desired_seen,
        was_uncertain,
        control,
        before_store,
    ));
    finish_imap_timer(timer, control, result)
}

fn apply_set_seen_inner(
    config: &ImapConfig,
    password: &str,
    reference: &RemoteEntryRef,
    desired_seen: bool,
    was_uncertain: bool,
    control: &RemoteControl,
    before_store: impl FnOnce() -> Result<()>,
) -> Result<SetSeenOutcome> {
    if config.mailbox != reference.mailbox {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "config mailbox does not match entry",
        )
        .into());
    }
    let mode = connection_mode(config)?;
    let client = connect_for_commands(config, mode, control)?;
    let mut session = client
        .login(&config.username, password)
        .map_err(|(error, _)| crate::sync_error::login_failure(error))?;
    crate::imap_identity::identify(&mut session)?;
    let mailbox = session.select(&reference.mailbox)?;
    if mailbox.uid_validity.map(u64::from) != Some(reference.uidvalidity) {
        return Ok(SetSeenOutcome::Conflict);
    }
    let uid = u32::try_from(reference.uid)?;
    let uid_str = uid.to_string();
    let before = session.uid_fetch(&uid_str, "(UID FLAGS)")?;
    let Some(message) = before.iter().find(|item| item.uid == Some(uid)) else {
        return Ok(SetSeenOutcome::Conflict);
    };
    let flags: Vec<String> = message.flags().iter().map(ToString::to_string).collect();
    let current_seen = flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Seen"));
    if current_seen == desired_seen {
        let _ = session.logout();
        return Ok(SetSeenOutcome::Confirmed(flags));
    }
    if was_uncertain {
        return Ok(SetSeenOutcome::Conflict);
    }
    let store_query = if desired_seen {
        "+FLAGS.SILENT (\\Seen)"
    } else {
        "-FLAGS.SILENT (\\Seen)"
    };
    control.check()?;
    before_store()?;
    control.check()?;
    if session.uid_store(&uid_str, store_query).is_err() {
        return Ok(SetSeenOutcome::OutcomeUnknown);
    }
    let after = match session.uid_fetch(&uid_str, "(UID FLAGS)") {
        Ok(value) => value,
        Err(_) => return Ok(SetSeenOutcome::OutcomeUnknown),
    };
    let Some(message) = after.iter().find(|item| item.uid == Some(uid)) else {
        return Ok(SetSeenOutcome::Conflict);
    };
    let flags: Vec<String> = message.flags().iter().map(ToString::to_string).collect();
    let confirmed_seen = flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Seen"));
    let _ = session.logout();
    if confirmed_seen == desired_seen {
        Ok(SetSeenOutcome::Confirmed(flags))
    } else {
        Ok(SetSeenOutcome::Conflict)
    }
}

#[cfg(test)]
mod sync_capability_tests {
    use super::{ImapProbe, MailboxProbe, MoveStrategy, SyncCapabilities};

    fn probe_with(capabilities: &[&str], mailboxes: Vec<MailboxProbe>) -> ImapProbe {
        let capabilities: Vec<String> = capabilities.iter().map(|s| (*s).to_owned()).collect();
        let sync_caps = SyncCapabilities::from_capabilities(&capabilities);
        let sync_mode = match crate::imap_sync_proto::choose_sync_mode(&sync_caps, false) {
            crate::imap_sync_proto::SyncMode::Qresync => "qresync",
            crate::imap_sync_proto::SyncMode::Condstore => "condstore",
            crate::imap_sync_proto::SyncMode::UidScan => "uid_scan",
        }
        .to_owned();
        ImapProbe {
            account_id: "acct".into(),
            capabilities,
            mailboxes,
            selected_mailbox: "INBOX".into(),
            uidvalidity: Some(1),
            uidnext: Some(10),
            highest_modseq: None,
            sync_mode,
            idle_supported: sync_caps.idle,
            move_strategy: sync_caps.move_strategy,
        }
    }

    #[test]
    fn derives_move_strategy_and_sync_flags_from_capabilities() {
        let full = SyncCapabilities::from_capabilities(&[
            "imap4rev1".into(),
            "move".into(),
            "uidplus".into(),
            "condstore".into(),
            "qresync".into(),
            "idle".into(),
            "special-use".into(),
        ]);
        assert_eq!(full.move_strategy, MoveStrategy::NativeMove);
        assert!(full.native_move && full.uidplus && full.condstore && full.qresync);
        assert!(full.idle && full.special_use);

        let uidplus_only =
            SyncCapabilities::from_capabilities(&["IMAP4rev1".into(), "UIDPLUS".into()]);
        assert_eq!(uidplus_only.move_strategy, MoveStrategy::CopyExpungeUidplus);
        assert!(!uidplus_only.native_move);

        let minimal = SyncCapabilities::from_capabilities(&["IMAP4rev1".into()]);
        assert_eq!(minimal.move_strategy, MoveStrategy::Unsupported);
        assert!(!minimal.condstore && !minimal.qresync && !minimal.idle && !minimal.special_use);
    }

    #[test]
    fn archive_mailbox_requires_single_selectable_special_use_match() {
        let selectable = MailboxProbe {
            name: "Archive".into(),
            delimiter: Some("/".into()),
            attributes: vec!["\\Archive".into()],
        };
        let noselect = MailboxProbe {
            name: "OldArchive".into(),
            delimiter: Some("/".into()),
            attributes: vec!["\\Archive".into(), "\\NoSelect".into()],
        };
        let other_archive = MailboxProbe {
            name: "All Mail".into(),
            delimiter: Some("/".into()),
            attributes: vec!["\\archive".into()],
        };

        let one = probe_with(&["SPECIAL-USE"], vec![selectable.clone(), noselect.clone()]);
        assert_eq!(
            one.archive_mailbox().map(|m| m.name.as_str()),
            Some("Archive")
        );

        let none = probe_with(&["SPECIAL-USE"], vec![noselect]);
        assert!(none.archive_mailbox().is_none());

        let ambiguous = probe_with(&["SPECIAL-USE"], vec![selectable, other_archive]);
        assert!(ambiguous.archive_mailbox().is_none());
    }
}

#[cfg(test)]
mod fetch_headers_tests {
    use super::fetch_headers;
    use mail_parser::MessageParser;
    use std::io::{self, Cursor, Read, Write};

    struct MockWire(Cursor<Vec<u8>>);
    impl Read for MockWire {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Write for MockWire {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn logged_in(replies: &str) -> imap::Session<MockWire> {
        let mut client = imap::Client::new(MockWire(Cursor::new(
            format!("* OK ready\r\na1 OK logged in\r\n{replies}").into_bytes(),
        )));
        client.read_greeting().unwrap();
        client.login("u", "p").unwrap_or_else(|_| panic!("login"))
    }

    #[test]
    fn skips_uid_confirmed_vanished_by_search() {
        let hdr = "From: a@example.test\r\nSubject: Hi\r\n\r\n";
        let replies = format!(
            "* 1 FETCH (UID 10 FLAGS (\\Seen) BODY[HEADER.FIELDS (FROM SUBJECT MESSAGE-ID)] {{{}}}\r\n{hdr})\r\n\
             a2 OK fetch done\r\n\
             * SEARCH\r\n\
             a3 OK search done\r\n",
            hdr.len()
        );
        let mut session = logged_in(&replies);
        let entries = fetch_headers(&mut session, &[10, 11], &MessageParser::default()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].uid, 10);
    }

    #[test]
    fn fails_when_live_uid_is_omitted_after_retry() {
        let hdr = "From: a@example.test\r\nSubject: Hi\r\n\r\n";
        let replies = format!(
            "* 1 FETCH (UID 10 FLAGS () BODY[HEADER.FIELDS (FROM SUBJECT MESSAGE-ID)] {{{}}}\r\n{hdr})\r\n\
             a2 OK fetch done\r\n\
             * SEARCH 11\r\n\
             a3 OK search done\r\n\
             a4 OK retry empty\r\n",
            hdr.len()
        );
        let mut session = logged_in(&replies);
        let err = fetch_headers(&mut session, &[10, 11], &MessageParser::default()).unwrap_err();
        assert!(err.to_string().contains("omitted live UID"));
    }
}

#[cfg(test)]
mod text_backfill_tests {
    use super::{
        ImapConfig, ImapProbe, MailboxProbe, MoveStrategy, Transport, decode_text_part_bytes,
        discover_sync_mailboxes, effective_mailboxes, select_text_part, strip_html_tags,
    };
    use imap_proto::{
        BodyContentCommon, BodyContentSinglePart, BodyStructure, ContentEncoding, ContentType,
    };
    use std::borrow::Cow;

    fn text_part(
        subtype: &'static str,
        encoding: ContentEncoding<'static>,
        charset: &'static str,
    ) -> BodyStructure<'static> {
        BodyStructure::Text {
            common: BodyContentCommon {
                ty: ContentType {
                    ty: Cow::Borrowed("TEXT"),
                    subtype: Cow::Borrowed(subtype),
                    params: Some(vec![(Cow::Borrowed("CHARSET"), Cow::Borrowed(charset))]),
                },
                disposition: None,
                language: None,
                location: None,
            },
            other: BodyContentSinglePart {
                id: None,
                md5: None,
                description: None,
                transfer_encoding: encoding,
                octets: 100,
            },
            lines: 2,
            extension: None,
        }
    }

    #[test]
    fn select_text_part_prefers_plain_over_html_and_skips_attachments() {
        let bs = BodyStructure::Multipart {
            common: BodyContentCommon {
                ty: ContentType {
                    ty: Cow::Borrowed("MULTIPART"),
                    subtype: Cow::Borrowed("MIXED"),
                    params: None,
                },
                disposition: None,
                language: None,
                location: None,
            },
            bodies: vec![BodyStructure::Multipart {
                common: BodyContentCommon {
                    ty: ContentType {
                        ty: Cow::Borrowed("MULTIPART"),
                        subtype: Cow::Borrowed("ALTERNATIVE"),
                        params: None,
                    },
                    disposition: None,
                    language: None,
                    location: None,
                },
                bodies: vec![
                    text_part("HTML", ContentEncoding::QuotedPrintable, "utf-8"),
                    text_part("PLAIN", ContentEncoding::Base64, "utf-8"),
                ],
                extension: None,
            }],
            extension: None,
        };
        let selected = select_text_part(&bs).unwrap();
        assert_eq!(selected.part_path, "1.2");
        assert_eq!(selected.subtype, "plain");
        assert_eq!(selected.encoding, "base64");
    }

    #[test]
    fn strip_html_tags_drops_scripts_styles_and_decodes_entities() {
        let html = "<html><head><style>.x{color:red}</style></head><body><script>alert(1)</script><p>Hello &amp; <b>LXX528</b><br>Line 2</p></body></html>";
        assert_eq!(strip_html_tags(html), "Hello & LXX528\nLine 2");
    }

    #[test]
    fn decode_text_part_bytes_handles_base64_and_qp_html() {
        let plain = super::SelectedTextPart {
            part_path: "1".into(),
            subtype: "plain".into(),
            encoding: "base64".into(),
            charset: Some("utf-8".into()),
        };
        assert_eq!(
            decode_text_part_bytes(b"SGVsbG8g5L2g5aW9", &plain).trim(),
            "Hello 你好"
        );
        let html = super::SelectedTextPart {
            part_path: "1".into(),
            subtype: "html".into(),
            encoding: "quoted-printable".into(),
            charset: Some("utf-8".into()),
        };
        assert_eq!(decode_text_part_bytes(b"<p>OLR=20ok</p>", &html), "OLR ok");
    }

    #[test]
    fn decode_header_fallback_recovers_raw_gbk_subject() {
        // Raw GBK bytes for "回复: 【P6900AI】 Pre1-OTA6 SW release"
        let mut raw = b"Subject: ".to_vec();
        raw.extend_from_slice(&[
            0xBB, 0xD8, 0xB8, 0xB4, b':', b' ', 0xA1, 0xBE, b'P', b'6', b'9', b'0', b'0', b'A',
            b'I', 0xA1, 0xBF, b' ', b'P', b'r', b'e', b'1', b'-', b'O', b'T', b'A', b'6', b' ',
            b'S', b'W', b' ', b'r', b'e', b'l', b'e', b'a', b's', b'e', b'\r', b'\n',
        ]);
        let parser = mail_parser::MessageParser::default();
        let parsed = parser.parse(&raw).unwrap();
        let recovered =
            super::decode_header_fallback(parsed.subject().unwrap_or_default(), &raw, b"subject:");
        assert_eq!(recovered, "回复: 【P6900AI】 Pre1-OTA6 SW release");
        // Clean UTF-8 passes through unchanged.
        assert_eq!(
            super::decode_header_fallback("正常中文主题", b"Subject: ok\r\n", b"subject:"),
            "正常中文主题"
        );
        // RFC 2047 GB2312 B/Q encoded words from real Outlook/Aliyun headers.
        let rfc2047 =
            b"Subject: =?GB2312?B?u9i4tDogob5QNjkwMEFJob8gUHJlMS1PVEE2IFNXIHJlbGVhc2U=?=\r\n";
        let parsed2 = parser.parse(rfc2047).unwrap();
        assert_eq!(
            super::decode_header_fallback(
                parsed2.subject().unwrap_or_default(),
                rfc2047,
                b"subject:"
            ),
            "回复: 【P6900AI】 Pre1-OTA6 SW release"
        );
        let rfc2047_split = b"Subject: =?gb2312?B?UmU6IFtFWFRFUk5BTF06ICC72Li0o7pGWTI3IKhDIFBsYW5uZWQgU01SIFNj?= =?gb2312?Q?hedule?=\r\n";
        let parsed3 = parser.parse(rfc2047_split).unwrap();
        assert_eq!(
            super::decode_header_fallback(
                parsed3.subject().unwrap_or_default(),
                rfc2047_split,
                b"subject:"
            ),
            "Re: [EXTERNAL]:  回复：FY27 – Planned SMR Schedule"
        );
    }

    #[test]
    fn effective_mailboxes_deduplicates_and_preserves_order() {
        let config = ImapConfig {
            account_id: "acct".into(),
            host: "127.0.0.1".into(),
            port: 1143,
            username: "user".into(),
            mailbox: " INBOX ".into(),
            mailboxes: vec![
                "".into(),
                "INBOX".into(),
                "Sent".into(),
                "  Archive  ".into(),
                "Sent".into(),
            ],
            transport: Transport::LocalPlaintext,
        };
        assert_eq!(
            effective_mailboxes(&config),
            vec!["INBOX".to_owned(), "Sent".to_owned(), "Archive".to_owned()]
        );

        let fallback: ImapConfig = serde_json::from_str(
            r#"{"account_id":"a","host":"127.0.0.1","port":1143,"username":"u","mailbox":"INBOX","transport":"local_plaintext"}"#,
        )
        .unwrap();
        assert_eq!(effective_mailboxes(&fallback), vec!["INBOX".to_owned()]);
    }

    #[test]
    fn discover_sync_mailboxes_selects_special_use_and_excludes_noselect() {
        let probe = ImapProbe {
            account_id: "acct".into(),
            capabilities: vec!["SPECIAL-USE".into()],
            mailboxes: vec![
                MailboxProbe {
                    name: "Sent".into(),
                    delimiter: Some("/".into()),
                    attributes: vec!["\\Sent".into()],
                },
                MailboxProbe {
                    name: "Drafts".into(),
                    delimiter: Some("/".into()),
                    attributes: vec!["\\Drafts".into()],
                },
                MailboxProbe {
                    name: "Archive".into(),
                    delimiter: Some("/".into()),
                    attributes: vec!["\\Archive".into()],
                },
                MailboxProbe {
                    name: "Container".into(),
                    delimiter: Some("/".into()),
                    attributes: vec!["\\NoSelect".into(), "\\Sent".into()],
                },
                MailboxProbe {
                    name: "Junk".into(),
                    delimiter: Some("/".into()),
                    attributes: vec!["\\Junk".into()],
                },
            ],
            selected_mailbox: "INBOX".into(),
            uidvalidity: None,
            uidnext: None,
            highest_modseq: None,
            sync_mode: "uid".into(),
            idle_supported: false,
            move_strategy: MoveStrategy::Unsupported,
        };
        assert_eq!(
            discover_sync_mailboxes(&probe),
            vec!["Archive".to_owned(), "Drafts".to_owned(), "Sent".to_owned()]
        );
    }
}
