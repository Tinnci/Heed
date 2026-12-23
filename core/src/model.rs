use serde::{Deserialize, Serialize};

use crate::priority::PriorityScore;

#[derive(Debug, Deserialize)]
pub struct FixtureSnapshot {
    pub account_id: String,
    pub mailbox: String,
    pub uidvalidity: u64,
    pub uidnext: u64,
    #[serde(default)]
    pub highest_modseq: Option<u64>,
    pub complete: bool,
    pub entries: Vec<FixtureEntry>,
}

#[derive(Debug, Deserialize)]
pub struct FixtureEntry {
    pub uid: u64,
    pub internal_date: i64,
    pub sender: String,
    pub subject: String,
    #[serde(default)]
    pub rfc_message_id: Option<String>,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references_json: Option<String>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SyncReport {
    pub mailbox_id: String,
    pub inserted: usize,
    pub updated: usize,
    pub deactivated: usize,
    pub uidvalidity_reset: bool,
}

#[derive(Debug, Serialize)]
pub struct SyncStatus {
    pub account_id: String,
    pub mailbox: String,
    pub phase: String,
    pub last_started_at: Option<i64>,
    pub last_success_at: Option<i64>,
    pub last_error_at: Option<i64>,
    pub error_code: Option<String>,
    pub next_attempt_at: Option<i64>,
    pub last_report: Option<SyncReport>,
}

#[derive(Debug, Serialize)]
pub struct MessageSummary {
    pub id: String,
    pub mailbox_id: String,
    pub uid: u64,
    pub internal_date: i64,
    pub sender: String,
    pub subject: String,
    pub flags: Vec<String>,
    pub body_cached: bool,
}

#[derive(Debug, Serialize)]
pub struct MessageDetail {
    #[serde(flatten)]
    pub summary: MessageSummary,
    pub rfc_message_id: Option<String>,
    pub body: Option<String>,
    pub body_page: BodyPage,
    pub source_trust: &'static str,
}

#[derive(Debug, Serialize)]
pub struct BodyPage {
    pub version: i64,
    pub total_chars: Option<usize>,
    pub offset: usize,
    pub end_offset: usize,
    pub truncated: bool,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct MessagePage {
    pub items: Vec<MessageSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PriorityItem {
    #[serde(flatten)]
    pub message: MessageSummary,
    pub priority: Option<PriorityScore>,
}

#[derive(Debug, Serialize)]
pub struct PriorityPage {
    pub items: Vec<PriorityItem>,
    pub next_cursor: Option<String>,
    pub mode: String,
    pub source_revision: i64,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Change {
    pub sequence: i64,
    pub kind: String,
    pub entity_id: String,
}

#[derive(Debug, Serialize)]
pub struct SetSeenOperation {
    pub id: String,
    pub command_id: String,
    pub entry_id: String,
    pub desired_seen: bool,
    pub status: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitDraft {
    pub command_id: String,
    pub account_id: String,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Serialize)]
pub struct SubmissionRecord {
    pub id: String,
    pub command_id: String,
    pub account_id: String,
    pub message_id: String,
    pub mime_sha256: String,
    pub status: String,
    pub sent_copy_status: String,
    pub response_code: Option<String>,
}

pub struct StoredSubmission {
    pub record: SubmissionRecord,
    pub envelope_from: String,
    pub recipients: Vec<String>,
    pub raw_mime: Vec<u8>,
}

/// Minimal local event export; deliberately contains no message content or addresses.
#[derive(Debug, Serialize)]
pub struct InteractionEvent {
    pub format_version: u32,
    pub sequence: i64,
    pub occurred_at: i64,
    pub entry_id: String,
    pub kind: String,
}

#[derive(Debug, Serialize)]
pub struct InteractionPage {
    pub items: Vec<InteractionEvent>,
    pub through_sequence: i64,
    pub next_after_sequence: Option<i64>,
}
