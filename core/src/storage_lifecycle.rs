//! Explicit, bounded cleanup of unreachable derived content. Raw mail is retained.
use crate::{application::Result, error::CoreError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_SCAN_SOURCES: usize = 100;
fn days() -> u32 {
    30
}
fn sources() -> u32 {
    10
}
fn rows() -> u32 {
    1000
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupPolicy {
    #[serde(default = "days")]
    pub retention_days: u32,
    #[serde(default = "sources")]
    pub max_sources: u32,
    #[serde(default = "rows")]
    pub max_rows: u32,
    #[serde(default)]
    pub after_source: Option<String>,
}
impl CleanupPolicy {
    pub fn validate(&self) -> Result<()> {
        if !(1..=3650).contains(&self.retention_days)
            || !(1..=20).contains(&self.max_sources)
            || !(1..=5000).contains(&self.max_rows)
            || self.after_source.as_ref().is_some_and(|s| s.len() > 128)
        {
            return Err(CoreError::InvalidArgument(
                "retention_days must be 1..3650, max_sources 1..20, max_rows 1..5000".into(),
            )
            .into());
        }
        Ok(())
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCleanup {
    pub preview_token: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupCounts {
    pub mime_parts: u64,
    pub attachments: u64,
    pub documents: u64,
    pub chunks: u64,
    pub vectors: u64,
    pub index_jobs: u64,
    pub embedding_jobs: u64,
    pub logical_bytes: u64,
}
impl CleanupCounts {
    pub fn rows(&self) -> u64 {
        self.mime_parts
            + self.attachments
            + self.documents
            + self.chunks
            + self.vectors
            + self.index_jobs
            + self.embedding_jobs
    }
    pub fn add(&mut self, other: &Self) {
        self.mime_parts += other.mime_parts;
        self.attachments += other.attachments;
        self.documents += other.documents;
        self.chunks += other.chunks;
        self.vectors += other.vectors;
        self.index_jobs += other.index_jobs;
        self.embedding_jobs += other.embedding_jobs;
        self.logical_bytes += other.logical_bytes;
    }
}
#[derive(Debug, Serialize)]
pub struct CleanupPreview {
    pub preview_token: String,
    pub cutoff_unix_seconds: i64,
    pub sources: usize,
    pub counts: CleanupCounts,
    pub scanned_sources: usize,
    pub skipped_oversized_sources: usize,
    pub scan_limit_reached: bool,
    pub next_source: Option<String>,
    pub retained: [&'static str; 6],
    pub disk_space_reclaimed: bool,
}
#[derive(Debug, Serialize)]
pub struct CleanupApplied {
    pub sources: usize,
    pub counts: CleanupCounts,
    pub disk_space_reclaimed: bool,
}
pub trait StorageLifecycleStore {
    fn preview_cleanup(&mut self, policy: &CleanupPolicy, now: i64) -> Result<CleanupPreview>;
    /// Cancellation is checked before each source and before commit; any error rolls back.
    fn apply_cleanup(
        &mut self,
        token: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<CleanupApplied>;
}
pub fn preview(store: &mut impl StorageLifecycleStore, params: &Value, now: i64) -> Result<Value> {
    let policy: CleanupPolicy = serde_json::from_value(params.clone())
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    policy.validate()?;
    Ok(serde_json::to_value(store.preview_cleanup(&policy, now)?)?)
}
pub fn apply(store: &mut impl StorageLifecycleStore, params: &Value) -> Result<Value> {
    let request: ApplyCleanup = serde_json::from_value(params.clone())
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    Ok(serde_json::to_value(
        store.apply_cleanup(&request.preview_token, &|| false)?,
    )?)
}
