//! Stable application errors, independent of CLI text and JSON-RPC numeric codes.
use std::{error::Error, fmt};

#[derive(Debug, Clone)]
pub enum CoreError {
    InvalidArgument(String),
    NotFound,
    CursorStale,
    ContentChanged,
    ResponseTooLarge,
    ContentTooLarge,
    ParseFailed,
    ParserTimeout,
    ParserCrashed,
    Busy,
    ModelUnavailable,
    InvalidModel,
    EmbeddingFailed,
    AnalysisFailed,
    InvalidAnalysisOutput,
    SearchBudgetExceeded,
    IdempotencyConflict,
    EntryStale,
    LocalStoreFailed,
    LocalIoFailed,
    OnlineRequired,
    TaskTimeout,
    RemoteTimeout,
    RemoteCancelled,
    RemoteFailed,
    TaskCancelled,
    ReadOnly,
}

impl CoreError {
    pub fn rpc_code(&self) -> i64 {
        match self {
            Self::InvalidArgument(_) => -32602,
            _ => -32000,
        }
    }
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "INVALID_ARGUMENT",
            Self::NotFound => "NOT_FOUND",
            Self::CursorStale => "CURSOR_STALE",
            Self::ContentChanged => "CONTENT_CHANGED",
            Self::ResponseTooLarge => "RESPONSE_TOO_LARGE",
            Self::ContentTooLarge => "CONTENT_TOO_LARGE",
            Self::ParseFailed => "PARSE_FAILED",
            Self::ParserTimeout => "PARSER_TIMEOUT",
            Self::ParserCrashed => "PARSER_CRASHED",
            Self::Busy => "CORE_BUSY",
            Self::ModelUnavailable => "MODEL_UNAVAILABLE",
            Self::InvalidModel => "INVALID_MODEL",
            Self::EmbeddingFailed => "EMBEDDING_FAILED",
            Self::AnalysisFailed => "ANALYSIS_FAILED",
            Self::InvalidAnalysisOutput => "INVALID_ANALYSIS_OUTPUT",
            Self::SearchBudgetExceeded => "SEARCH_BUDGET_EXCEEDED",
            Self::IdempotencyConflict => "IDEMPOTENCY_CONFLICT",
            Self::EntryStale => "ENTRY_STALE",
            Self::LocalStoreFailed => "LOCAL_STORE_FAILED",
            Self::LocalIoFailed => "LOCAL_IO_FAILED",
            Self::OnlineRequired => "ONLINE_REQUIRED",
            Self::TaskTimeout => "LOCAL_TASK_TIMEOUT",
            Self::RemoteTimeout => "REMOTE_TIMEOUT",
            Self::RemoteCancelled => "REMOTE_CANCELLED",
            Self::RemoteFailed => "REMOTE_FAILED",
            Self::TaskCancelled => "TASK_CANCELLED",
            Self::ReadOnly => "READ_ONLY_MODE",
        }
    }
    pub fn suggested_action(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "Check the command schema and input values.",
            Self::NotFound => "List or search current messages and use a returned local ID.",
            Self::CursorStale => "Restart the search without a cursor.",
            Self::ContentChanged => "Restart reading this message at offset zero.",
            Self::ResponseTooLarge => "Request fewer fields or items, or use a bounded text view.",
            Self::ContentTooLarge => {
                "Choose a smaller message or attachment within local processing limits."
            }
            Self::ParseFailed | Self::ParserTimeout | Self::ParserCrashed => {
                "Inspect the cached source or retry after updating the local parser."
            }
            Self::Busy => "Retry after the current local task or transaction completes.",
            Self::ModelUnavailable => {
                "Configure a verified local model directory for this task; embeddings require local-embeddings."
            }
            Self::InvalidModel => {
                "Install the pinned model again and check its manifest and file hashes."
            }
            Self::EmbeddingFailed => {
                "Inspect the local embedding worker and retry the pure indexing job."
            }
            Self::AnalysisFailed | Self::InvalidAnalysisOutput => {
                "Inspect the local analysis worker and its bounded output; retry only this local task."
            }
            Self::SearchBudgetExceeded => {
                "Narrow account, mailbox, sender or date filters and search again."
            }
            Self::IdempotencyConflict => {
                "Read the existing operation; use a new command ID for a different intent."
            }
            Self::EntryStale => {
                "List current messages again; do not reuse an entry from an old UIDVALIDITY epoch."
            }
            Self::LocalStoreFailed => {
                "Check profile integrity and available disk space before retrying local work."
            }
            Self::LocalIoFailed => {
                "Check the local profile directory, permissions and available disk space."
            }
            Self::OnlineRequired => {
                "Configure an online core owner before requesting remote synchronization."
            }
            Self::TaskCancelled => {
                "Explicitly retry cancelled index jobs if you want to resume derived work."
            }
            Self::RemoteTimeout | Self::RemoteCancelled | Self::RemoteFailed => {
                "Read operation receipts before retrying remote writes; cached local reads remain available."
            }
            Self::TaskTimeout => {
                "Reduce local workload or retry the pure local task after it stops."
            }
            Self::ReadOnly => "Unset HEED_READ_ONLY to enable mailbox mutations or outbound mail.",
        }
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidArgument(message) => message,
            Self::NotFound => "message not found",
            Self::CursorStale => "search cursor stale; restart without cursor",
            Self::ContentChanged => "message content changed during reading",
            Self::ResponseTooLarge => "response exceeds the local output budget",
            Self::ContentTooLarge => "content exceeds local processing limits",
            Self::ParseFailed => "could not parse cached MIME content",
            Self::ParserTimeout => "local parser exceeded its wall time budget",
            Self::ParserCrashed => "local parser exited without a valid result",
            Self::Busy => "the requested local resource is busy",
            Self::ModelUnavailable => "local inference model is not available",
            Self::InvalidModel => "local inference model failed validation",
            Self::EmbeddingFailed => "local embedding worker failed or exceeded its time budget",
            Self::AnalysisFailed => "local analysis worker failed",
            Self::InvalidAnalysisOutput => "local analysis output failed validation",
            Self::SearchBudgetExceeded => "exact vector search exceeded its processing budget",
            Self::IdempotencyConflict => "command_id was already used for a different intent",
            Self::EntryStale => "mailbox entry is no longer current",
            Self::LocalStoreFailed => "local storage operation failed",
            Self::LocalIoFailed => "local file operation failed",
            Self::OnlineRequired => "an online core owner is required",
            Self::TaskTimeout => "local task exceeded its processing budget",
            Self::RemoteTimeout => "remote operation exceeded its wall time budget",
            Self::RemoteCancelled => "remote operation was cancelled",
            Self::RemoteFailed => "remote mail operation failed",
            Self::TaskCancelled => "derived content work was cancelled",
            Self::ReadOnly => "read-only mode (HEED_READ_ONLY=1) blocks modifying or sending mail",
        })
    }
}
impl Error for CoreError {}
