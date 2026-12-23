//! Immutable vector projections and leased pure jobs. All publication fences are
//! checked in the same transaction as the vector writes.
use super::{Database, Result};
use crate::{
    content,
    embedding::{DIMENSION, Model, Segment},
    error::CoreError,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) fn migrate(c: &Connection) -> Result<()> {
    c.execute_batch("BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS embedding_models(id TEXT PRIMARY KEY,directory TEXT NOT NULL,identity_json TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS semantic_state(id INTEGER PRIMARY KEY CHECK(id=1),model_id TEXT REFERENCES embedding_models(id),revision INTEGER NOT NULL DEFAULT 0);
        INSERT OR IGNORE INTO semantic_state(id) VALUES(1);
        CREATE TABLE IF NOT EXISTS embedding_jobs(id TEXT PRIMARY KEY,chunk_id TEXT NOT NULL REFERENCES content_chunks(id) ON DELETE CASCADE,
            model_id TEXT NOT NULL REFERENCES embedding_models(id),status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','obsolete')),
            attempts INTEGER NOT NULL DEFAULT 0,lease_token TEXT,last_error TEXT,created_at INTEGER NOT NULL,started_at INTEGER,finished_at INTEGER,
            UNIQUE(chunk_id,model_id));
        CREATE INDEX IF NOT EXISTS embedding_jobs_pending ON embedding_jobs(status,created_at,id);
        CREATE TABLE IF NOT EXISTS chunk_vectors(id INTEGER PRIMARY KEY,chunk_id TEXT NOT NULL REFERENCES content_chunks(id) ON DELETE CASCADE,
            model_id TEXT NOT NULL REFERENCES embedding_models(id),start_char INTEGER NOT NULL,end_char INTEGER NOT NULL,
            dimension INTEGER NOT NULL CHECK(dimension=384),vector BLOB NOT NULL CHECK(length(vector)=1536),
            UNIQUE(chunk_id,model_id,start_char,end_char));
        CREATE INDEX IF NOT EXISTS chunk_vectors_by_model ON chunk_vectors(model_id,id);
        CREATE TRIGGER IF NOT EXISTS semantic_vectors_ai AFTER INSERT ON chunk_vectors BEGIN UPDATE semantic_state SET revision=revision+1 WHERE id=1; END;
        CREATE TRIGGER IF NOT EXISTS semantic_vectors_ad AFTER DELETE ON chunk_vectors BEGIN UPDATE semantic_state SET revision=revision+1 WHERE id=1; END;
        PRAGMA user_version=10; COMMIT;")?;
    Ok(())
}
pub struct EmbeddingClaim {
    pub id: String,
    pub chunk_id: String,
    pub model_id: String,
    pub text: String,
    pub token: String,
}
pub struct VectorRow {
    pub id: i64,
    pub chunk_id: String,
    pub entry_id: String,
    pub vector: Vec<u8>,
}

impl Database {
    pub fn semantic_revision(&self) -> Result<i64> {
        Ok(self.connection.query_row(
            "SELECT revision FROM semantic_state WHERE id=1",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn lexical_candidates(
        &self,
        input: &crate::application::LocalSearchParams,
    ) -> Result<Vec<(String, String)>> {
        let sql=format!("SELECT e.id,c.id FROM content_chunks c JOIN chunks_fts ON chunks_fts.rowid=c.rowid
            JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id JOIN mailboxes m ON m.id=e.mailbox_id
            WHERE {filters} AND chunks_fts MATCH ?1 AND src.parser_version=?8 AND d.parser_version=?8
            ORDER BY bm25(chunks_fts),e.internal_date DESC,e.id,c.id LIMIT 5000",filters=super::read_store::SEARCH_FILTERS);
        let mut stmt = self.connection.prepare(&sql)?;
        Ok(stmt
            .query_map(
                params![
                    crate::application::literal_fts(&input.query),
                    input.account_id,
                    input.mailbox,
                    input.sender,
                    input.since,
                    input.before,
                    input.unread,
                    content::PARSER_VERSION
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn configure_model(&mut self, model: &Model, at: i64) -> Result<Value> {
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT INTO embedding_models(id,directory,identity_json) VALUES(?1,?2,?3)
            ON CONFLICT(id) DO UPDATE SET directory=excluded.directory",
            params![
                model.model_id,
                model.directory.to_str().ok_or(CoreError::InvalidModel)?,
                serde_json::to_string(&model.identity)?
            ],
        )?;
        let changed=tx.execute("UPDATE semantic_state SET model_id=?1,revision=revision+1 WHERE id=1 AND model_id IS NOT ?1",[&model.model_id])?>0;
        tx.commit()?;
        self.enqueue_embeddings(at)?;
        Ok(
            json!({"model_id":model.model_id,"changed":changed,"dimension":DIMENSION,"preprocessing":crate::embedding::PREPROCESSING}),
        )
    }
    pub fn active_model(&self) -> Result<Option<Model>> {
        let row:Option<(String,String,String)>=self.connection.query_row("SELECT m.id,m.directory,m.identity_json FROM embedding_models m JOIN semantic_state s ON s.model_id=m.id WHERE s.id=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        row.map(|(model_id, path, identity)| {
            Ok(Model {
                model_id,
                directory: path.into(),
                identity: serde_json::from_str(&identity)?,
            })
        })
        .transpose()
    }
    pub(super) fn recover_embedding_jobs(&mut self) -> Result<()> {
        self.connection.execute("UPDATE embedding_jobs SET status=CASE WHEN attempts<3 THEN 'queued' ELSE 'failed' END,lease_token=NULL,last_error='process_interrupted' WHERE status='running'",[])?;
        self.enqueue_embeddings(0)
    }
    pub fn enqueue_embeddings(&mut self, at: i64) -> Result<()> {
        // An obsolete source can become active again. Preserve failed jobs for explicit retry.
        self.connection.execute("UPDATE embedding_jobs SET status='queued',attempts=0,last_error=NULL,finished_at=NULL WHERE status='obsolete'
            AND model_id=(SELECT model_id FROM semantic_state WHERE id=1)
            AND EXISTS(SELECT 1 FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
                JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id
                WHERE c.id=embedding_jobs.chunk_id AND d.parser_version=?1 AND src.parser_version=?1 AND e.active=1)",[content::PARSER_VERSION])?;
        self.connection.execute("INSERT OR IGNORE INTO embedding_jobs(id,chunk_id,model_id,status,created_at)
            SELECT 'embed:'||c.id||':'||st.model_id,c.id,st.model_id,'queued',?1
            FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id JOIN semantic_state st ON st.id=1
            WHERE st.model_id IS NOT NULL AND d.parser_version=?2 AND src.parser_version=?2
                AND EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id WHERE s.source_id=d.source_id AND e.active=1)",params![at,content::PARSER_VERSION])?;
        Ok(())
    }
    pub fn claim_embedding_job(&mut self, at: i64) -> Result<Option<EmbeddingClaim>> {
        let tx = self.connection.transaction()?;
        tx.execute("UPDATE embedding_jobs SET status='obsolete',lease_token=NULL,finished_at=?1 WHERE status='queued' AND
            (model_id IS NOT (SELECT model_id FROM semantic_state WHERE id=1) OR NOT EXISTS(
            SELECT 1 FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id
            WHERE c.id=embedding_jobs.chunk_id AND src.parser_version=?2 AND d.parser_version=?2 AND e.active=1))",params![at,content::PARSER_VERSION])?;
        let row:Option<(String,String,String,String)>=tx.query_row("SELECT j.id,j.chunk_id,j.model_id,c.text FROM embedding_jobs j JOIN content_chunks c ON c.id=j.chunk_id
            WHERE j.status='queued' AND j.attempts<3 ORDER BY j.created_at,j.id LIMIT 1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let claim = if let Some((id, chunk_id, model_id, text)) = row {
            let token = Uuid::new_v4().to_string();
            tx.execute("UPDATE embedding_jobs SET status='running',attempts=attempts+1,lease_token=?2,started_at=?3,last_error=NULL WHERE id=?1",params![id,token,at])?;
            Some(EmbeddingClaim {
                id,
                chunk_id,
                model_id,
                text,
                token,
            })
        } else {
            None
        };
        tx.commit()?;
        Ok(claim)
    }
    pub fn finish_embedding_job(
        &mut self,
        p: &EmbeddingClaim,
        result: std::result::Result<&[Segment], &str>,
        at: i64,
    ) -> Result<bool> {
        let tx = self.connection.transaction()?;
        let leased:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM embedding_jobs WHERE id=?1 AND chunk_id=?2 AND model_id=?3 AND status='running' AND lease_token=?4)",params![p.id,p.chunk_id,p.model_id,p.token],|r|r.get(0))?;
        if !leased {
            return Ok(false);
        }
        let current:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id JOIN semantic_state st ON st.id=1
            WHERE c.id=?1 AND c.text=?2 AND st.model_id=?3 AND d.parser_version=?4 AND src.parser_version=?4 AND e.active=1)",params![p.chunk_id,p.text,p.model_id,content::PARSER_VERSION],|r|r.get(0))?;
        if !current {
            tx.execute("UPDATE embedding_jobs SET status='obsolete',lease_token=NULL,finished_at=?2 WHERE id=?1",params![p.id,at])?;
            tx.commit()?;
            return Ok(false);
        }
        match result {
            Ok(segments) => {
                crate::embedding::validate_segments(segments, p.text.chars().count())?;
                for s in segments {
                    let bytes: Vec<u8> = s.vector.iter().flat_map(|f| f.to_le_bytes()).collect();
                    tx.execute("INSERT OR IGNORE INTO chunk_vectors(chunk_id,model_id,start_char,end_char,dimension,vector) VALUES(?1,?2,?3,?4,?5,?6)",params![p.chunk_id,p.model_id,s.start as i64,s.end as i64,DIMENSION as i64,bytes])?;
                }
                tx.execute("UPDATE embedding_jobs SET status='succeeded',lease_token=NULL,last_error=NULL,finished_at=?2 WHERE id=?1",params![p.id,at])?;
            }
            Err(code) => {
                tx.execute("UPDATE embedding_jobs SET status='failed',lease_token=NULL,last_error=?2,finished_at=?3 WHERE id=?1",params![p.id,code,at])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }
    pub fn retry_embedding_job(&mut self, id: &str) -> Result<Value> {
        let row:Option<(String,bool)>=self.connection.query_row("SELECT status, coalesce(model_id=(SELECT model_id FROM semantic_state WHERE id=1),0)
            AND EXISTS(SELECT 1 FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id
            WHERE c.id=embedding_jobs.chunk_id AND d.parser_version=?2 AND src.parser_version=?2 AND e.active=1)
            FROM embedding_jobs WHERE id=?1",params![id,content::PARSER_VERSION],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (status, current) = row.ok_or(CoreError::NotFound)?;
        if !current {
            return Err(CoreError::ContentChanged.into());
        }
        let changed = if matches!(status.as_str(), "failed" | "obsolete") {
            self.connection.execute("UPDATE embedding_jobs SET status='queued',attempts=0,lease_token=NULL,last_error=NULL,started_at=NULL,finished_at=NULL WHERE id=?1",[id])?>0
        } else {
            false
        };
        Ok(json!({"id":id,"changed":changed,"status":if changed {"queued"} else {&status}}))
    }
    pub fn semantic_status(&self) -> Result<Value> {
        let model = self.active_model()?;
        let revision: i64 = self.connection.query_row(
            "SELECT revision FROM semantic_state WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        let mut stmt=self.connection.prepare("SELECT status,count(*) FROM embedding_jobs WHERE model_id=(SELECT model_id FROM semantic_state WHERE id=1) GROUP BY status")?;
        let jobs: serde_json::Map<String, Value> = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, json!(r.get::<_, i64>(1)?)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let (chunks,vectors):(i64,i64)=self.connection.query_row("SELECT count(DISTINCT v.chunk_id),count(*) FROM chunk_vectors v
            JOIN content_chunks c ON c.id=v.chunk_id JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            WHERE v.model_id=(SELECT model_id FROM semantic_state WHERE id=1) AND d.parser_version=?1 AND src.parser_version=?1
            AND EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id WHERE s.source_id=d.source_id AND e.active=1)",[content::PARSER_VERSION],|r|Ok((r.get(0)?,r.get(1)?)))?;
        Ok(
            json!({"model_id":model.as_ref().map(|m|&m.model_id),"dimension":DIMENSION,"preprocessing":crate::embedding::PREPROCESSING,
            "revision":revision,"indexed_chunks":chunks,"vectors":vectors,"jobs":jobs,"available_in_binary":cfg!(feature="local-embeddings")}),
        )
    }
    pub fn vector_page(
        &self,
        model: &str,
        after: i64,
        after_entry: &str,
        input: &crate::application::LocalSearchParams,
    ) -> Result<Vec<VectorRow>> {
        let sql=format!("SELECT v.id,v.chunk_id,e.id,v.vector FROM chunk_vectors v JOIN content_chunks c ON c.id=v.chunk_id
            JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id JOIN mailboxes m ON m.id=e.mailbox_id
            WHERE {filters} AND v.model_id=?8 AND (v.id>?9 OR (v.id=?9 AND e.id>?11)) AND src.parser_version=?10 AND d.parser_version=?10
            ORDER BY v.id,e.id LIMIT 256",filters=super::read_store::SEARCH_FILTERS);
        let mut stmt = self.connection.prepare(&sql)?;
        Ok(stmt
            .query_map(
                params![
                    input.query,
                    input.account_id,
                    input.mailbox,
                    input.sender,
                    input.since,
                    input.before,
                    input.unread,
                    model,
                    after,
                    content::PARSER_VERSION,
                    after_entry
                ],
                |r| {
                    Ok(VectorRow {
                        id: r.get(0)?,
                        chunk_id: r.get(1)?,
                        entry_id: r.get(2)?,
                        vector: r.get(3)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn semantic_hit(&self, entry: &str, chunk: &str) -> Result<Value> {
        // Fail before allocating unbounded repeated metadata. Raw metadata remains accessible
        // through the existing bounded protocol; search is a small projection.
        let bytes:Option<i64>=self.connection.query_row("SELECT length(CAST(e.subject AS BLOB))+length(CAST(e.sender AS BLOB))+coalesce(length(CAST(e.rfc_message_id AS BLOB)),0)
            +length(CAST(m.account_id AS BLOB))+length(CAST(m.server_name AS BLOB))
            FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id WHERE e.id=?1 AND e.active=1",[entry],|r|r.get(0)).optional()?;
        if bytes.is_some_and(|n| n > 16384) {
            return Err(CoreError::ResponseTooLarge.into());
        }
        let mut stmt=self.connection.prepare("SELECT e.id,m.account_id,m.server_name,e.subject,e.sender,e.internal_date,e.rfc_message_id,
            s.source_id,s.revision,d.parser_version,d.part_key,d.id,d.kind,c.id,c.start_char,c.end_char,substr(c.text,1,240),d.page_number,d.section_label
            FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id JOIN mailboxes m ON m.id=e.mailbox_id
            WHERE e.id=?1 AND c.id=?2 AND e.active=1 AND src.parser_version=?3 AND d.parser_version=?3")?;
        Ok(stmt.query_row(params![entry,chunk,content::PARSER_VERSION],|r|Ok(json!({"entry_id":r.get::<_,String>(0)?,"account_id":r.get::<_,String>(1)?,"mailbox":r.get::<_,String>(2)?,"subject":r.get::<_,String>(3)?,"sender":r.get::<_,String>(4)?,"internal_date":r.get::<_,i64>(5)?,"rfc_message_id":r.get::<_,Option<String>>(6)?,
            "source_id":r.get::<_,String>(7)?,"source_version":r.get::<_,i64>(8)?,"parser_version":r.get::<_,i64>(9)?,"part_key":r.get::<_,String>(10)?,"document_id":r.get::<_,String>(11)?,"kind":r.get::<_,String>(12)?,"chunk_id":r.get::<_,String>(13)?,
            "locator":{"page_number":r.get::<_,Option<u32>>(17)?,"section_label":r.get::<_,Option<String>>(18)?,"document_id":r.get::<_,String>(11)?,"unit":"unicode_codepoint","start":r.get::<_,i64>(14)?,"end":r.get::<_,i64>(15)?},"match":{"field":"document","text":r.get::<_,String>(16)?},"relevance":{"method":"cosine","score":0.0}})))?)
    }
}
