//! Application read use cases. Transport adapters share validation, cursors and provenance.
use crate::{db::Database, error::CoreError, model::MessageDetail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub struct SearchIdentity {
    pub profile_id: String,
    pub revision: i64,
}
pub struct MessageContext {
    pub detail: MessageDetail,
    pub account_id: String,
    pub mailbox: String,
}

/// Storage returns facts/projections; use cases own wire-independent reading policy.
pub trait ReadStore {
    fn search_identity(&self) -> Result<SearchIdentity>;
    fn search_entries(&self, input: &LocalSearchParams, offset: usize) -> Result<Vec<Value>>;
    fn message(
        &self,
        id: &str,
        offset: usize,
        count: usize,
        version: Option<i64>,
    ) -> Result<Option<MessageContext>>;
    fn index_status(&self, account: Option<&str>, mailbox: Option<&str>) -> Result<Value>;
}

fn page_size() -> usize {
    20
}
fn text_size() -> usize {
    4000
}
fn lexical() -> String {
    "lexical".into()
}
fn overview() -> String {
    "overview".into()
}
fn default_sort() -> String {
    "relevance".into()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalSearchParams {
    #[serde(default)]
    pub query: String,
    #[serde(default = "lexical")]
    pub mode: String,
    #[serde(default = "default_sort")]
    pub sort: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub mailbox: Option<String>,
    #[serde(default)]
    pub sender: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub since: Option<i64>,
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub unread: bool,
    #[serde(default = "page_size")]
    pub limit: usize,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadMessageParams {
    pub id: String,
    #[serde(default = "overview")]
    pub view: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "text_size")]
    pub max_chars: usize,
    #[serde(default)]
    pub if_version: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct SearchCursor {
    version: u8,
    fingerprint: String,
    revision: Value,
    offset: usize,
}

fn invalid(message: &str) -> Box<dyn std::error::Error> {
    CoreError::InvalidArgument(message.into()).into()
}

fn validate_chunk(offset: usize, count: usize, version: Option<i64>) -> Result<()> {
    if !(1..=32000).contains(&count) || offset > i32::MAX as usize || version.is_some_and(|v| v < 1)
    {
        return Err(invalid(
            "max_chars must be 1..32000, offset 0..2147483647 and if_version positive",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexStatusParams {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    mailbox: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetMessageParams {
    id: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "text_size")]
    max_chars: usize,
    #[serde(default)]
    if_version: Option<i64>,
}

pub struct ReadService<'a, S: ReadStore = Database> {
    store: &'a S,
}
impl<'a, S: ReadStore> ReadService<'a, S> {
    pub fn new(store: &'a S) -> Self {
        Self { store }
    }
    pub fn dispatch(&self, method: &str, value: &Value) -> Result<Value> {
        fn params<T: for<'de> Deserialize<'de>>(value: &Value) -> Result<T> {
            serde_json::from_value(value.clone()).map_err(|e| invalid(&e.to_string()))
        }
        match method {
            "search_local" => self.search(&params(value)?),
            "read_message" => self.read(&params(value)?),
            "get_index_status" => {
                let input: IndexStatusParams = params(value)?;
                self.store
                    .index_status(input.account_id.as_deref(), input.mailbox.as_deref())
            }
            "get_message" => {
                let input: GetMessageParams = params(value)?;
                validate_chunk(input.offset, input.max_chars, input.if_version)?;
                let message = self.store.message(
                    &input.id,
                    input.offset,
                    input.max_chars,
                    input.if_version,
                )?;
                Ok(json!(message.map(|context| context.detail)))
            }
            _ => Err(invalid("unknown read use case")),
        }
    }
    pub fn read(&self, input: &ReadMessageParams) -> Result<Value> {
        validate_chunk(input.offset, input.max_chars, input.if_version)?;
        if !matches!(input.view.as_str(), "metadata" | "overview" | "text") {
            return Err(invalid("view must be metadata, overview or text"));
        }
        if input.view != "text" && input.offset != 0 {
            return Err(invalid("offset requires text view"));
        }
        let count = match input.view.as_str() {
            "metadata" => 0,
            "overview" => input.max_chars.min(240),
            _ => input.max_chars,
        };
        let context = self
            .store
            .message(&input.id, input.offset, count.max(1), input.if_version)?
            .ok_or(CoreError::NotFound)?;
        let message = context.detail;
        let (account, mailbox) = (context.account_id, context.mailbox);
        let mut result = json!(&message.summary);
        let object = result.as_object_mut().expect("summary object");
        object.insert("rfc_message_id".into(), message.rfc_message_id.into());
        object.insert("account_id".into(), account.into());
        object.insert("mailbox".into(), mailbox.into());
        if input.view != "metadata" {
            let page = message.body_page;
            object.insert("body".into(), json!({"text":message.body,"cached":message.summary.body_cached,
                "version":page.version,"total_chars":page.total_chars,"offset":page.offset,
                "end_offset":page.end_offset,"truncated":page.truncated,"next_offset":page.next_offset,
                "locator":{"kind":"normalized_body","unit":"unicode_codepoint",
                    "version":page.version,"start":page.offset,"end":page.end_offset}}));
        }
        Ok(
            json!({"schema_version":"1.0","view":input.view,"source_trust":"untrusted","message":result}),
        )
    }

    pub fn search(&self, input: &LocalSearchParams) -> Result<Value> {
        validate_search(input)?;
        let identity = self.store.search_identity()?;
        let revision = identity.revision;
        let paging = SearchPagination::new(input, &identity.profile_id, None, json!(revision))?;
        let offset = paging.offset;
        let mut items = self.store.search_entries(input, offset)?;
        let more = items.len() > input.limit;
        items.truncate(input.limit);
        let next_cursor = paging.next(more, input.limit)?;
        Ok(
            json!({"schema_version":"1.0", "source_trust":"untrusted", "items":items,
            "page":{"next_cursor":next_cursor}, "meta":{"source_revision":revision,
                "has_more":more, "coverage":self.store.index_status(input.account_id.as_deref(),input.mailbox.as_deref())?}}),
        )
    }
}

/// Shared query validation and revision-bound pagination for message and content projections.
pub(crate) fn validate_search(input: &LocalSearchParams) -> Result<()> {
    if input.query.len() > 256 || input.query.contains('\0') {
        return Err(invalid("query must be at most 256 UTF-8 bytes without NUL"));
    }
    if !matches!(input.mode.as_str(), "lexical" | "substring") || !(1..=100).contains(&input.limit)
    {
        return Err(invalid(
            "mode must be lexical or substring; limit must be 1..100",
        ));
    }
    if !matches!(input.sort.as_str(), "relevance" | "date_desc") {
        return Err(invalid("sort must be relevance or date_desc"));
    }
    if input.since.zip(input.before).is_some_and(|(a, b)| a >= b) {
        return Err(invalid("since must be earlier than before"));
    }
    for field in [
        &input.account_id,
        &input.mailbox,
        &input.sender,
        &input.subject,
    ]
    .into_iter()
    .flatten()
    {
        if field.len() > 1024 || field.contains('\0') {
            return Err(invalid(
                "filter must be at most 1024 UTF-8 bytes without NUL",
            ));
        }
    }
    Ok(())
}
pub(crate) fn literal_fts(query: &str) -> String {
    query
        .split_whitespace()
        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}
pub(crate) struct SearchPagination {
    fingerprint: String,
    revision: Value,
    pub offset: usize,
}
impl SearchPagination {
    pub fn new(
        input: &LocalSearchParams,
        profile: &str,
        namespace: Option<&str>,
        revision: Value,
    ) -> Result<Self> {
        let mut signature = serde_json::to_value(input)?;
        signature.as_object_mut().unwrap().remove("cursor");
        signature.as_object_mut().unwrap().remove("limit");
        // Preserve the existing message cursor fingerprint and wire representation.
        let identity = if let Some(namespace) = namespace {
            serde_json::to_vec(&(signature, profile, namespace))?
        } else {
            serde_json::to_vec(&(signature, profile))?
        };
        let fingerprint = format!("{:x}", Sha256::digest(identity));
        let offset = if let Some(encoded) = &input.cursor {
            if encoded.len() > 2048 {
                return Err(invalid("invalid search cursor"));
            }
            let cursor: SearchCursor = serde_json::from_slice(
                &URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| invalid("invalid search cursor"))?,
            )
            .map_err(|_| invalid("invalid search cursor"))?;
            if cursor.version != 1
                || cursor.fingerprint != fingerprint
                || cursor.offset > i32::MAX as usize
            {
                return Err(invalid("search cursor does not match query and filters"));
            }
            if cursor.revision != revision {
                return Err(CoreError::CursorStale.into());
            }
            cursor.offset
        } else {
            0
        };
        Ok(Self {
            fingerprint,
            revision,
            offset,
        })
    }
    pub fn next(self, more: bool, limit: usize) -> Result<Option<String>> {
        if more {
            Ok(Some(URL_SAFE_NO_PAD.encode(serde_json::to_vec(
                &SearchCursor {
                    version: 1,
                    fingerprint: self.fingerprint,
                    revision: self.revision,
                    offset: self.offset + limit,
                },
            )?)))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct NoReads;
    impl ReadStore for NoReads {
        fn search_identity(&self) -> Result<SearchIdentity> {
            panic!("invalid input reached storage")
        }
        fn search_entries(&self, _: &LocalSearchParams, _: usize) -> Result<Vec<Value>> {
            panic!("invalid input reached storage")
        }
        fn message(
            &self,
            _: &str,
            _: usize,
            _: usize,
            _: Option<i64>,
        ) -> Result<Option<MessageContext>> {
            panic!("invalid input reached storage")
        }
        fn index_status(&self, _: Option<&str>, _: Option<&str>) -> Result<Value> {
            panic!("invalid input reached storage")
        }
    }
    #[test]
    fn every_adapter_gets_the_same_validation_before_storage() {
        let service = ReadService::new(&NoReads);
        for (method, input) in [
            ("get_message", json!({"id":"x","max_chars":0})),
            ("get_message", json!({"id":"x","if_version":0})),
            ("read_message", json!({"id":"x","view":"raw"})),
            ("read_message", json!({"id":"x","offset":1})),
            ("search_local", json!({"limit":101})),
            ("get_index_status", json!({"unexpected":true})),
        ] {
            let error = service.dispatch(method, &input).unwrap_err();
            assert_eq!(
                error.downcast_ref::<CoreError>().unwrap().code(),
                "INVALID_ARGUMENT"
            );
        }
    }
}
