//! Durable cancellation and diagnostics, entirely separate from remote mail work.
use super::{Database, Result};
use rusqlite::params;
use serde_json::{Value, json};
impl Database {
    /// Admission policy only: existing leases and explicit jobs are unaffected.
    pub fn background_indexing_paused(&self) -> Result<bool> {
        Ok(self.connection.query_row(
            "SELECT paused FROM background_indexing_state WHERE id=1",
            [],
            |r| r.get(0),
        )?)
    }
    /// A cheap admission probe; claims still recheck source/model validity.
    /// Feature-disabled embeddings must not reserve the parser slot forever.
    pub fn background_content_pending(&self) -> Result<bool> {
        let parses: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM index_jobs WHERE status='queued' AND attempts<3)",
            [],
            |r| r.get(0),
        )?;
        if parses || !cfg!(feature = "local-embeddings") {
            return Ok(parses);
        }
        Ok(self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM embedding_jobs WHERE status='queued' AND attempts<3)",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn set_background_indexing_paused(&mut self, paused: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE background_indexing_state SET paused=?1 WHERE id=1",
            [paused],
        )?;
        Ok(())
    }
    pub fn cancel_index_jobs(&mut self, at: i64) -> Result<Value> {
        let tx = self.connection.transaction()?;
        let mut count = 0;
        for table in ["index_jobs", "embedding_jobs"] {
            count+=tx.execute(&format!("UPDATE {table} SET status='failed',lease_token=NULL,last_error='TASK_CANCELLED',finished_at=?1 WHERE status IN ('queued','running')"),[at])?;
        }
        tx.commit()?;
        Ok(json!({"cancelled":count}))
    }
    pub fn runtime_storage_status(&self) -> Result<Value> {
        let c = &self.connection;
        let page_count: i64 = c.pragma_query_value(None, "page_count", |r| r.get(0))?;
        let page_size: i64 = c.pragma_query_value(None, "page_size", |r| r.get(0))?;
        let free: i64 = c.pragma_query_value(None, "freelist_count", |r| r.get(0))?;
        let mut bytes = serde_json::Map::new();
        for (key, sql) in [
            (
                "raw_mime",
                "SELECT coalesce(sum(byte_len),0) FROM mime_sources",
            ),
            (
                "attachment_blobs",
                "SELECT coalesce(sum(byte_len),0) FROM attachment_blobs",
            ),
            (
                "document_text",
                "SELECT coalesce(sum(length(CAST(text AS BLOB))),0) FROM documents",
            ),
            (
                "chunk_text",
                "SELECT coalesce(sum(length(CAST(text AS BLOB))),0) FROM content_chunks",
            ),
            (
                "vectors",
                "SELECT coalesce(sum(length(vector)),0) FROM chunk_vectors",
            ),
        ] {
            bytes.insert(
                key.to_owned(),
                json!(c.query_row(sql, [], |r| r.get::<_, i64>(0))?),
            );
        }
        let jobs:Vec<Value>=c.prepare("SELECT kind,status,count(*),min(CASE WHEN status='queued' AND created_at>0 THEN created_at END) FROM (SELECT kind,status,created_at FROM index_jobs UNION ALL SELECT 'embed_chunk',status,created_at FROM embedding_jobs) GROUP BY kind,status ORDER BY kind,status")?.query_map([],|r|Ok(json!({"kind":r.get::<_,String>(0)?,"status":r.get::<_,String>(1)?,"count":r.get::<_,i64>(2)?,"oldest_queued_at":r.get::<_,Option<i64>>(3)?})))?.collect::<rusqlite::Result<_>>()?;
        Ok(
            json!({"scope":"profile_database","logical_bytes":bytes,"sqlite_allocated_bytes":page_count*page_size,"sqlite_free_bytes":free*page_size,"excluded":["wal","backups","external_models","temporary_files"],"jobs":jobs}),
        )
    }
    pub fn extraction_coverage(&self, source: &str, version: i64) -> Result<Value> {
        let mut states = serde_json::Map::new();
        let mut stmt=self.connection.prepare("SELECT extraction,count(*) FROM mime_parts WHERE source_id=?1 AND parser_version=?2 GROUP BY extraction")?;
        for row in stmt.query_map(params![source, version], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (k, v) = row?;
            states.insert(k, json!(v));
        }
        let status: Option<(String, Option<String>)> = self
            .connection
            .query_row(
                "SELECT status,last_error FROM index_jobs WHERE source_id=?1 AND parser_version=?2",
                params![source, crate::content::PARSER_VERSION],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let state = match status.as_ref() {
            Some((_, Some(code))) if code == "TASK_CANCELLED" => "cancelled",
            Some((s, _)) if s == "queued" => "queued",
            Some((s, _)) if s == "running" => "running",
            Some((s, _)) if s == "failed" => "failed",
            _ if version != crate::content::PARSER_VERSION => "outdated",
            _ if states.keys().any(|k| k != "extracted" && k != "container") => "partial",
            _ => "complete",
        };
        Ok(
            json!({"state":state,"freshness":if version==crate::content::PARSER_VERSION {"current"}else{"outdated"},"expected_parser_version":crate::content::PARSER_VERSION,"part_states":states,"scope":"cached_source","remote_completeness":"unknown"}),
        )
    }
}
use rusqlite::OptionalExtension;
