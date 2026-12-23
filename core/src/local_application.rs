//! Local use cases shared by all transports. Request policy lives here; the store
//! executes complete transactions and never receives RPC envelopes or credentials.
use crate::{application::Result, error::CoreError, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn page_size() -> usize {
    50
}
fn retention_days() -> u32 {
    90
}
fn dry_run() -> bool {
    true
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "page_size")]
    pub limit: usize,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub query: String,
    #[serde(default = "page_size")]
    pub limit: usize,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changes {
    #[serde(default)]
    pub after_sequence: i64,
    #[serde(default = "page_size")]
    pub limit: usize,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub account_id: String,
    pub mailbox: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    #[serde(default = "retention_days")]
    pub keep_days: u32,
    #[serde(default = "dry_run")]
    pub dry_run: bool,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    #[serde(default)]
    pub after_sequence: i64,
    #[serde(default)]
    pub through_sequence: Option<i64>,
    #[serde(default = "page_size")]
    pub limit: usize,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    Shown,
    Opened,
    PriorityUp,
    PriorityDown,
}
impl InteractionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Shown => "shown",
            Self::Opened => "opened",
            Self::PriorityUp => "priority_up",
            Self::PriorityDown => "priority_down",
        }
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interaction {
    pub entry_id: String,
    pub kind: InteractionKind,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    pub command_id: String,
    pub entry_id: String,
    pub seen: bool,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandId {
    pub command_id: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryId {
    pub id: String,
}
#[derive(Debug, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum LocalCommand {
    ListMessages(Page),
    ListPriority(Page),
    Search(Search),
    GetChanges(Changes),
    GetSyncStatus(Scope),
    PruneShownEvents(Retention),
    ExportInteractions(Export),
    RecordInteraction(Interaction),
    SetSeen(Seen),
    GetOperation(CommandId),
    GetEntryOperation(EntryId),
    PrepareSubmission(SubmitDraft),
    GetSubmission(CommandId),
}
fn invalid(message: &str) -> Box<dyn std::error::Error> {
    CoreError::InvalidArgument(message.into()).into()
}
pub fn identifier(value: &str, name: &str, max: usize) -> Result<()> {
    if value.is_empty() || value.len() > max || value.contains('\0') {
        return Err(invalid(&format!(
            "{name} must be nonempty, at most {max} UTF-8 bytes and contain no NUL"
        )));
    }
    Ok(())
}
fn limit(value: usize, max: usize) -> Result<()> {
    if !(1..=max).contains(&value) {
        Err(invalid(&format!("limit must be 1..{max}")))
    } else {
        Ok(())
    }
}
pub fn no_params(value: &Value) -> Result<()> {
    if value.is_null() || value.as_object().is_some_and(|v| v.is_empty()) {
        Ok(())
    } else {
        Err(invalid("this operation accepts no parameters"))
    }
}
impl LocalCommand {
    pub fn parse(method: &str, params: &Value) -> Result<Self> {
        // Legacy no-argument/default requests may omit params. Required fields still fail.
        let params = if params.is_null() {
            json!({})
        } else {
            params.clone()
        };
        let command: Self = serde_json::from_value(json!({"method":method,"params":params}))
            .map_err(|_| invalid("parameters do not match the method schema"))?;
        command.validate()?;
        Ok(command)
    }
    fn validate(&self) -> Result<()> {
        match self {
            Self::ListMessages(p) | Self::ListPriority(p) => {
                limit(p.limit, 100)?;
                if let Some(c) = &p.cursor {
                    identifier(c, "cursor", 2048)?;
                }
            }
            Self::Search(p) => {
                limit(p.limit, 100)?;
                if p.query.len() > 256 || p.query.contains('\0') {
                    return Err(invalid("query exceeds 256 UTF-8 bytes or contains NUL"));
                }
            }
            Self::GetChanges(p) => {
                limit(p.limit, 1000)?;
                if p.after_sequence < 0 {
                    return Err(invalid("after_sequence must be nonnegative"));
                }
            }
            Self::GetSyncStatus(p) => {
                identifier(&p.account_id, "account_id", 1024)?;
                identifier(&p.mailbox, "mailbox", 1024)?;
            }
            Self::PruneShownEvents(p) => {
                if !(1..=3650).contains(&p.keep_days) {
                    return Err(invalid("keep_days must be 1..3650"));
                }
            }
            Self::ExportInteractions(p) => {
                limit(p.limit, 500)?;
                if p.after_sequence < 0 || p.through_sequence.is_some_and(|n| n < 0) {
                    return Err(invalid("event sequence must be nonnegative"));
                }
            }
            Self::RecordInteraction(p) => identifier(&p.entry_id, "entry_id", 1024)?,
            Self::SetSeen(p) => {
                identifier(&p.entry_id, "entry_id", 1024)?;
                identifier(&p.command_id, "command_id", 128)?;
            }
            Self::GetOperation(p) | Self::GetSubmission(p) => {
                identifier(&p.command_id, "command_id", 128)?
            }
            Self::GetEntryOperation(p) => identifier(&p.id, "id", 1024)?,
            Self::PrepareSubmission(p) => {
                identifier(&p.command_id, "command_id", 128)?;
                identifier(&p.account_id, "account_id", 1024)?;
                if !(1..=100).contains(&p.to.len())
                    || p.body.len() > 9 * 1024 * 1024
                    || p.subject.len() > 16384
                    || p.subject.contains(['\r', '\n', '\0'])
                {
                    return Err(invalid("draft exceeds recipient, body or header limits"));
                }
                for address in std::iter::once(&p.from).chain(&p.to) {
                    identifier(address, "address", 1024)?;
                    if address.contains(['\r', '\n']) {
                        return Err(invalid("address contains a line break"));
                    }
                }
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy)]
pub struct Timestamp {
    pub seconds: i64,
    pub milliseconds: i64,
}
impl Timestamp {
    pub fn now() -> Result<Self> {
        let value = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        Ok(Self {
            seconds: i64::try_from(value.as_secs())?,
            milliseconds: i64::try_from(value.as_millis())?,
        })
    }
}
pub struct PreparedMime {
    pub message_id: String,
    pub bytes: Vec<u8>,
}
/// Validation and MIME assembly happen before a transport acquires the store lock.
pub struct PreparedLocal {
    command: LocalCommand,
    time: Timestamp,
    mime: Option<PreparedMime>,
}
impl PreparedLocal {
    pub fn parse(method: &str, params: &Value) -> Result<Self> {
        Self::new(LocalCommand::parse(method, params)?, Timestamp::now()?)
    }
    pub fn new(command: LocalCommand, time: Timestamp) -> Result<Self> {
        command.validate()?;
        if time.seconds < 0 || time.milliseconds < 0 {
            return Err(invalid("timestamp must be nonnegative"));
        }
        let mime = if let LocalCommand::PrepareSubmission(draft) = &command {
            let (message_id, bytes) = crate::smtp_source::build_mime(draft)
                .map_err(|_| invalid("invalid envelope address or MIME draft"))?;
            Some(PreparedMime { message_id, bytes })
        } else {
            None
        };
        Ok(Self {
            command,
            time,
            mime,
        })
    }
}
#[derive(Serialize)]
#[serde(untagged)]
pub enum LocalOutput {
    Messages(MessagePage),
    Priority(PriorityPage),
    Search(Vec<MessageSummary>),
    Changes(Vec<Change>),
    Sync(Option<SyncStatus>),
    Retention(Value),
    Events(InteractionPage),
    Sequence { sequence: i64 },
    Seen(SetSeenOperation),
    Operation(Option<SetSeenOperation>),
    Submission(SubmissionRecord),
    OptionalSubmission(Option<SubmissionRecord>),
}
pub trait LocalStore {
    /// Each command is a complete query or atomic transaction. No network work.
    fn execute(
        &mut self,
        command: &LocalCommand,
        time: Timestamp,
        mime: Option<&PreparedMime>,
    ) -> Result<LocalOutput>;
}
pub struct LocalResult {
    pub value: Value,
    pub wake_sync: bool,
}
pub struct LocalService<'a, S: LocalStore> {
    store: &'a mut S,
}
impl<'a, S: LocalStore> LocalService<'a, S> {
    pub fn new(store: &'a mut S) -> Self {
        Self { store }
    }
    pub fn dispatch(&mut self, method: &str, params: &Value) -> Result<LocalResult> {
        self.execute(LocalCommand::parse(method, params)?, Timestamp::now()?)
    }
    pub fn execute(&mut self, command: LocalCommand, time: Timestamp) -> Result<LocalResult> {
        self.execute_prepared(PreparedLocal::new(command, time)?)
    }
    pub fn execute_prepared(&mut self, prepared: PreparedLocal) -> Result<LocalResult> {
        let output = self
            .store
            .execute(&prepared.command, prepared.time, prepared.mime.as_ref())
            .map_err(storage_error)?;
        let wake_sync = matches!(&output,LocalOutput::Seen(p) if matches!(p.status.as_str(),"pending"|"outcome_unknown"));
        Ok(LocalResult {
            value: serde_json::to_value(output)?,
            wake_sync,
        })
    }
}
pub fn storage_error(error: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    if error.is::<CoreError>() {
        return error;
    }
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        return match io.kind() {
            std::io::ErrorKind::InvalidInput => invalid("local argument or cursor is invalid"),
            std::io::ErrorKind::NotFound => CoreError::NotFound.into(),
            _ => CoreError::LocalIoFailed.into(),
        };
    }
    if let Some(rusqlite::Error::SqliteFailure(code, _)) = error.downcast_ref::<rusqlite::Error>()
        && matches!(
            code.code,
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
        )
    {
        return CoreError::Busy.into();
    }
    CoreError::LocalStoreFailed.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    struct NoStore;
    impl LocalStore for NoStore {
        fn execute(
            &mut self,
            _: &LocalCommand,
            _: Timestamp,
            _: Option<&PreparedMime>,
        ) -> Result<LocalOutput> {
            panic!("invalid input reached a transaction")
        }
    }
    #[test]
    fn strict_validation_precedes_storage_for_all_local_use_cases() {
        let mut store = NoStore;
        let mut app = LocalService::new(&mut store);
        for (method, params) in [
            (
                "set_seen",
                json!({"entry_id":"a","command_id":"c","seen":true,"send":true}),
            ),
            (
                "set_seen",
                json!({"entry_id":"a","command_id":"x".repeat(129),"seen":true}),
            ),
            ("record_interaction", json!({"entry_id":"a","kind":"send"})),
            ("list_messages", json!({"limit":0})),
            ("get_changes", json!({"after_sequence":-1})),
            ("prune_shown_events", json!({"keep_days":0})),
            ("export_interactions", json!({"limit":501})),
            ("get_operation", json!({"command_id":"a\0b"})),
            ("get_entry_operation", json!({"id":""})),
            (
                "prepare_submission",
                json!({"command_id":"c","account_id":"a","from":"malformed","to":["to@example.test"],"subject":"test","body":"test"}),
            ),
        ] {
            let error = app
                .dispatch(method, &params)
                .err()
                .expect("invalid request accepted");
            assert_eq!(
                error.downcast_ref::<CoreError>().unwrap().code(),
                "INVALID_ARGUMENT"
            );
        }
    }
}
