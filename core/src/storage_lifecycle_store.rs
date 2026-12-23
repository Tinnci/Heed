//! Reachability roots are checked again inside the cleanup write transaction.
use super::Database;
use crate::{application::Result, error::CoreError, storage_lifecycle::*};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
const QUERY_BUDGET: Duration = Duration::from_secs(2);
struct QueryBudget<'a> {
    connection: &'a Connection,
    started: Instant,
}
impl<'a> QueryBudget<'a> {
    fn new(connection: &'a Connection) -> Result<Self> {
        let started = Instant::now();
        connection.progress_handler(1000, Some(move || started.elapsed() >= QUERY_BUDGET))?;
        Ok(Self {
            connection,
            started,
        })
    }
    fn finish<T>(self, result: Result<T>) -> Result<T> {
        if self.started.elapsed() >= QUERY_BUDGET {
            Err(CoreError::TaskTimeout.into())
        } else {
            result
        }
    }
}
impl Drop for QueryBudget<'_> {
    fn drop(&mut self) {
        let _ = self.connection.progress_handler(0, None::<fn() -> bool>);
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stamp {
    profile: String,
    content: i64,
    semantic: i64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Token {
    version: u32,
    policy: CleanupPolicy,
    cutoff: i64,
    stamp: Stamp,
    digest: String,
}
#[derive(Serialize)]
struct Candidate {
    source: String,
    counts: CleanupCounts,
    parser_version: i64,
    parsed_at: Option<i64>,
    jobs_digest: String,
}
struct Plan {
    candidates: Vec<Candidate>,
    counts: CleanupCounts,
    scanned: usize,
    oversized: usize,
    next: Option<String>,
}
fn stamp(c: &Connection) -> Result<Stamp> {
    Ok(Stamp {
        profile: c.query_row("SELECT profile_id FROM search_state WHERE id=1", [], |r| {
            r.get(0)
        })?,
        content: c.query_row(
            "SELECT revision FROM content_index_state WHERE id=1",
            [],
            |r| r.get(0),
        )?,
        semantic: c.query_row("SELECT revision FROM semantic_state WHERE id=1", [], |r| {
            r.get(0)
        })?,
    })
}
fn plan(c: &Connection, policy: &CleanupPolicy, cutoff: i64) -> Result<Plan> {
    let mut stmt = c.prepare("SELECT id FROM mime_sources WHERE id>?1 ORDER BY id LIMIT ?2")?;
    let sources = stmt
        .query_map(
            params![
                policy.after_source.as_deref().unwrap_or(""),
                MAX_SCAN_SOURCES as i64
            ],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if sources.len() == MAX_SCAN_SOURCES {
        sources.last().cloned()
    } else {
        None
    };
    let mut result = Plan {
        candidates: vec![],
        counts: CleanupCounts::default(),
        scanned: sources.len(),
        oversized: 0,
        next,
    };
    for source in sources {
        let eligible:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM mime_sources s WHERE s.id=?1
            AND max(coalesce(s.parsed_at,0),
                coalesce((SELECT max(max(created_at,coalesce(started_at,0),coalesce(finished_at,0))) FROM index_jobs WHERE source_id=s.id),0),
                coalesce((SELECT max(max(j.created_at,coalesce(j.started_at,0),coalesce(j.finished_at,0))) FROM embedding_jobs j JOIN content_chunks ch ON ch.id=j.chunk_id JOIN documents d ON d.id=ch.document_id WHERE d.source_id=s.id),0))<=?2
            AND NOT EXISTS(SELECT 1 FROM entry_sources r WHERE r.source_id=s.id)
            AND NOT EXISTS(SELECT 1 FROM analysis_jobs j WHERE j.source_id=s.id)
            AND NOT EXISTS(SELECT 1 FROM index_jobs j WHERE j.source_id=s.id AND j.status IN ('queued','running'))
            AND NOT EXISTS(SELECT 1 FROM embedding_jobs j JOIN content_chunks ch ON ch.id=j.chunk_id JOIN documents d ON d.id=ch.document_id WHERE d.source_id=s.id AND j.status IN ('queued','running'))
            AND (EXISTS(SELECT 1 FROM mime_parts p WHERE p.source_id=s.id) OR EXISTS(SELECT 1 FROM index_jobs j WHERE j.source_id=s.id)))",params![source,cutoff],|r|r.get(0))?;
        if !eligible {
            continue;
        }
        let count = |sql: &str| -> Result<u64> {
            let bounded = format!(
                "SELECT count(*) FROM ({} LIMIT 5001)",
                sql.replacen("SELECT count(*)", "SELECT 1", 1)
            );
            Ok(c.query_row(&bounded, [&source], |r| r.get::<_, i64>(0))? as u64)
        };
        let mut counts = CleanupCounts {
            mime_parts: count("SELECT count(*) FROM mime_parts WHERE source_id=?1")?,
            attachments: count("SELECT count(*) FROM attachments WHERE source_id=?1")?,
            documents: count("SELECT count(*) FROM documents WHERE source_id=?1")?,
            chunks: count(
                "SELECT count(*) FROM content_chunks ch JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1",
            )?,
            vectors: count(
                "SELECT count(*) FROM chunk_vectors v JOIN content_chunks ch ON ch.id=v.chunk_id JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1",
            )?,
            index_jobs: count("SELECT count(*) FROM index_jobs WHERE source_id=?1")?,
            embedding_jobs: count(
                "SELECT count(*) FROM embedding_jobs j JOIN content_chunks ch ON ch.id=j.chunk_id JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1",
            )?,
            logical_bytes: 0,
        };
        if counts.rows() > u64::from(policy.max_rows) {
            result.oversized += 1;
            continue;
        }
        if result.candidates.len() < policy.max_sources as usize
            && result.counts.rows() + counts.rows() <= u64::from(policy.max_rows)
        {
            counts.logical_bytes=c.query_row("SELECT (SELECT coalesce(sum(length(CAST(text AS BLOB))),0) FROM documents WHERE source_id=?1)+(SELECT coalesce(sum(length(CAST(ch.text AS BLOB))),0) FROM content_chunks ch JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1)+(SELECT coalesce(sum(length(v.vector)),0) FROM chunk_vectors v JOIN content_chunks ch ON ch.id=v.chunk_id JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1)",[&source],|r|r.get::<_,i64>(0))? as u64;
            let (parser_version, parsed_at) = c.query_row(
                "SELECT parser_version,parsed_at FROM mime_sources WHERE id=?1",
                [&source],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut jobs=c.prepare("SELECT id,status,attempts,created_at,started_at,finished_at FROM (
                SELECT id,status,attempts,created_at,started_at,finished_at FROM index_jobs WHERE source_id=?1
                UNION ALL SELECT j.id,j.status,j.attempts,j.created_at,j.started_at,j.finished_at FROM embedding_jobs j JOIN content_chunks ch ON ch.id=j.chunk_id JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1) ORDER BY id LIMIT 5000")?;
            let rows = jobs
                .query_map([&source], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let jobs_digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&rows)?));
            result.counts.add(&counts);
            result.candidates.push(Candidate {
                source,
                counts,
                parser_version,
                parsed_at,
                jobs_digest,
            });
        }
    }
    Ok(result)
}
fn digest(plan: &Plan) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&plan.candidates)?)
    ))
}
impl StorageLifecycleStore for Database {
    fn preview_cleanup(&mut self, policy: &CleanupPolicy, now: i64) -> Result<CleanupPreview> {
        policy.validate()?;
        let cutoff = now
            .checked_sub(i64::from(policy.retention_days) * 86400)
            .ok_or_else(|| CoreError::InvalidArgument("invalid cleanup time".into()))?;
        let tx = self.connection.transaction()?;
        let budget = QueryBudget::new(&tx)?;
        let result = (|| -> Result<_> {
            let snapshot = stamp(&tx)?;
            let selected = plan(&tx, policy, cutoff)?;
            let token = Token {
                version: 1,
                policy: policy.clone(),
                cutoff,
                stamp: snapshot,
                digest: digest(&selected)?,
            };
            let preview_token = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&token)?);
            Ok((preview_token, selected))
        })();
        let (preview_token, selected) = budget.finish(result)?;
        tx.commit()?;
        Ok(CleanupPreview {
            preview_token,
            cutoff_unix_seconds: cutoff,
            sources: selected.candidates.len(),
            counts: selected.counts,
            scanned_sources: selected.scanned,
            skipped_oversized_sources: selected.oversized,
            scan_limit_reached: selected.scanned == MAX_SCAN_SOURCES,
            next_source: selected.next,
            retained: [
                "raw_mime",
                "attachment_blobs",
                "referenced_sources_and_retained_analysis",
                "pending_jobs",
                "mail_and_remote_operations",
                "model_configuration",
            ],
            disk_space_reclaimed: false,
        })
    }
    fn apply_cleanup(
        &mut self,
        token: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<CleanupApplied> {
        if token.len() > 8192 {
            return Err(CoreError::InvalidArgument("cleanup token too large".into()).into());
        }
        let token: Token = URL_SAFE_NO_PAD
            .decode(token)
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .ok_or_else(|| CoreError::InvalidArgument("invalid cleanup token".into()))?;
        token.policy.validate()?;
        if token.version != 1 {
            return Err(CoreError::InvalidArgument("unsupported cleanup token".into()).into());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        if token.cutoff > now - i64::from(token.policy.retention_days) * 86400 {
            return Err(CoreError::InvalidArgument(
                "cleanup token cutoff violates retention policy".into(),
            )
            .into());
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let budget = QueryBudget::new(&tx)?;
        let result = (|| -> Result<_> {
            if cancelled() {
                return Err(CoreError::TaskCancelled.into());
            }
            if stamp(&tx)? != token.stamp {
                return Err(CoreError::ContentChanged.into());
            }
            let selected = plan(&tx, &token.policy, token.cutoff)?;
            if digest(&selected)? != token.digest {
                return Err(CoreError::ContentChanged.into());
            }
            for candidate in &selected.candidates {
                if cancelled() {
                    return Err(CoreError::TaskCancelled.into());
                }
                let source = &candidate.source;
                tx.execute("DELETE FROM embedding_jobs WHERE chunk_id IN (SELECT ch.id FROM content_chunks ch JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1)",[source])?;
                tx.execute("DELETE FROM chunk_vectors WHERE chunk_id IN (SELECT ch.id FROM content_chunks ch JOIN documents d ON d.id=ch.document_id WHERE d.source_id=?1)",[source])?;
                tx.execute("DELETE FROM content_chunks WHERE document_id IN (SELECT id FROM documents WHERE source_id=?1)",[source])?;
                tx.execute("DELETE FROM documents WHERE source_id=?1", [source])?;
                tx.execute("DELETE FROM attachments WHERE source_id=?1", [source])?;
                tx.execute("DELETE FROM mime_parts WHERE source_id=?1", [source])?;
                tx.execute("DELETE FROM index_jobs WHERE source_id=?1", [source])?;
                tx.execute(
                    "UPDATE mime_sources SET parser_version=0,parsed_at=NULL WHERE id=?1",
                    [source],
                )?;
            }
            if !selected.candidates.is_empty() {
                tx.execute(
                    "UPDATE content_index_state SET revision=revision+1 WHERE id=1",
                    [],
                )?;
            }
            if cancelled() {
                return Err(CoreError::TaskCancelled.into());
            }
            Ok(selected)
        })();
        let selected = budget.finish(result)?;
        tx.commit()?;
        Ok(CleanupApplied {
            sources: selected.candidates.len(),
            counts: selected.counts,
            disk_space_reclaimed: false,
        })
    }
}

pub(super) fn migrate(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE INDEX IF NOT EXISTS documents_by_source ON documents(source_id,id);
        CREATE INDEX IF NOT EXISTS attachments_by_source ON attachments(source_id,id);",
    )?;
    Ok(())
}
