//! SQLite facts/projections and fenced, restartable jobs for pure MIME derivation.
use super::{Database, RemoteEntryRef, Result};
use crate::content::{self, PARSER_VERSION, ParsedContent};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Read;
use uuid::Uuid;

pub(super) fn migrate(connection: &Connection) -> Result<()> {
    connection.execute_batch("BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS mime_sources (
            id TEXT PRIMARY KEY, raw_mime BLOB NOT NULL, byte_len INTEGER NOT NULL,
            parser_version INTEGER NOT NULL DEFAULT 0, parsed_at INTEGER);
        CREATE TABLE IF NOT EXISTS source_versions (
            entry_id TEXT PRIMARY KEY REFERENCES mailbox_entries(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL DEFAULT 0);
        INSERT OR IGNORE INTO source_versions(entry_id) SELECT id FROM mailbox_entries;
        CREATE TABLE IF NOT EXISTS entry_sources (
            entry_id TEXT PRIMARY KEY REFERENCES mailbox_entries(id) ON DELETE CASCADE,
            source_id TEXT NOT NULL REFERENCES mime_sources(id), revision INTEGER NOT NULL,
            fetched_at INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS entry_sources_by_content ON entry_sources(source_id);
        CREATE TABLE IF NOT EXISTS mime_parts (
            source_id TEXT NOT NULL REFERENCES mime_sources(id), parser_version INTEGER NOT NULL,
            part_key TEXT NOT NULL, parent_key TEXT, media_type TEXT NOT NULL, filename TEXT,
            disposition TEXT, content_id TEXT, offset_space TEXT NOT NULL,
            raw_start INTEGER NOT NULL, raw_end INTEGER NOT NULL, decoded_bytes INTEGER NOT NULL,
            decoded_sha256 TEXT NOT NULL, encoding_problem INTEGER NOT NULL, extraction TEXT NOT NULL,
            PRIMARY KEY(source_id,parser_version,part_key));
        CREATE TABLE IF NOT EXISTS attachment_blobs (id TEXT PRIMARY KEY, data BLOB NOT NULL, byte_len INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS attachments (
            id TEXT PRIMARY KEY, source_id TEXT NOT NULL, parser_version INTEGER NOT NULL, part_key TEXT NOT NULL,
            blob_id TEXT NOT NULL REFERENCES attachment_blobs(id),
            FOREIGN KEY(source_id,parser_version,part_key) REFERENCES mime_parts(source_id,parser_version,part_key));
        CREATE TABLE IF NOT EXISTS documents (
            id TEXT PRIMARY KEY, source_id TEXT NOT NULL, parser_version INTEGER NOT NULL, part_key TEXT NOT NULL,
            kind TEXT NOT NULL, text TEXT NOT NULL, total_chars INTEGER NOT NULL, truncated INTEGER NOT NULL,
            FOREIGN KEY(source_id,parser_version,part_key) REFERENCES mime_parts(source_id,parser_version,part_key));
        CREATE TABLE IF NOT EXISTS content_chunks (
            id TEXT PRIMARY KEY, document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL, start_char INTEGER NOT NULL, end_char INTEGER NOT NULL, text TEXT NOT NULL,
            UNIQUE(document_id,ordinal));
        CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(text,content='content_chunks',content_rowid='rowid');
        CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON content_chunks BEGIN
            INSERT INTO chunks_fts(rowid,text) VALUES(new.rowid,new.text); END;
        CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON content_chunks BEGIN
            INSERT INTO chunks_fts(chunks_fts,rowid,text) VALUES('delete',old.rowid,old.text); END;
        CREATE TRIGGER IF NOT EXISTS chunks_au AFTER UPDATE OF text ON content_chunks BEGIN
            INSERT INTO chunks_fts(chunks_fts,rowid,text) VALUES('delete',old.rowid,old.text);
            INSERT INTO chunks_fts(rowid,text) VALUES(new.rowid,new.text); END;
        CREATE TABLE IF NOT EXISTS content_index_state (id INTEGER PRIMARY KEY CHECK(id=1),revision INTEGER NOT NULL DEFAULT 0);
        INSERT OR IGNORE INTO content_index_state(id) VALUES(1);
        CREATE TABLE IF NOT EXISTS index_jobs (
            id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind='parse_mime'), source_id TEXT NOT NULL REFERENCES mime_sources(id),
            parser_version INTEGER NOT NULL, status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','obsolete')),
            attempts INTEGER NOT NULL DEFAULT 0, lease_token TEXT, last_error TEXT,
            created_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER,
            UNIQUE(source_id,parser_version));
        CREATE INDEX IF NOT EXISTS index_jobs_pending ON index_jobs(status,created_at,id);
        CREATE TRIGGER IF NOT EXISTS source_entry_ai AFTER INSERT ON mailbox_entries BEGIN
            INSERT INTO source_versions(entry_id) VALUES(new.id); END;
        CREATE TRIGGER IF NOT EXISTS source_body_au AFTER UPDATE OF body ON mailbox_entries
            WHEN old.body IS NOT new.body BEGIN
            DELETE FROM entry_sources WHERE entry_id=new.id;
            UPDATE source_versions SET revision=revision+1 WHERE entry_id=new.id;
            UPDATE content_index_state SET revision=revision+1 WHERE id=1; END;
        CREATE TRIGGER IF NOT EXISTS source_entry_au AFTER UPDATE OF active ON mailbox_entries
            WHEN old.active IS NOT new.active BEGIN
            UPDATE content_index_state SET revision=revision+1 WHERE id=1; END;
        CREATE TRIGGER IF NOT EXISTS source_ref_ai AFTER INSERT ON entry_sources BEGIN
            UPDATE content_index_state SET revision=revision+1 WHERE id=1; END;
        CREATE TRIGGER IF NOT EXISTS source_ref_ad AFTER DELETE ON entry_sources BEGIN
            UPDATE content_index_state SET revision=revision+1 WHERE id=1; END;
        CREATE TRIGGER IF NOT EXISTS source_ref_au AFTER UPDATE OF source_id,revision ON entry_sources
            WHEN old.source_id IS NOT new.source_id OR old.revision IS NOT new.revision BEGIN
            UPDATE content_index_state SET revision=revision+1 WHERE id=1; END;")?;
    let kind: String = connection.query_row(
        "SELECT type FROM sqlite_master WHERE name='message_content'",
        [],
        |r| r.get(0),
    )?;
    if kind == "table" {
        let mut statement =
            connection.prepare("SELECT rowid,entry_id,fetched_at FROM message_content")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let rowid: i64 = row.get(0)?;
            let entry: String = row.get(1)?;
            let at: i64 = row.get(2)?;
            // Legacy profiles may contain sources larger than the new parsing budget.
            // Stream their hashes and copy within SQLite; do not allocate their whole MIME in Rust.
            let mut blob =
                connection.blob_open("main", "message_content", "raw_mime", rowid, true)?;
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 65536];
            loop {
                let size = blob.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                hash.update(&buffer[..size]);
            }
            drop(blob);
            let source = format!("{:x}", hash.finalize());
            connection.execute(
                "INSERT OR IGNORE INTO mime_sources(id,raw_mime,byte_len) SELECT ?1,raw_mime,length(raw_mime) FROM message_content WHERE rowid=?2",
                params![source, rowid],
            )?;
            connection.execute(
                "UPDATE source_versions SET revision=revision+1 WHERE entry_id=?1",
                [&entry],
            )?;
            connection.execute(
                "INSERT OR REPLACE INTO entry_sources(entry_id,source_id,revision,fetched_at)
                VALUES(?1,?2,(SELECT revision FROM source_versions WHERE entry_id=?1),?3)",
                params![entry, source, at],
            )?;
            connection.execute("INSERT OR IGNORE INTO index_jobs(id,kind,source_id,parser_version,status,created_at)
                VALUES(?1,'parse_mime',?2,?3,'queued',?4)", params![job_id(&source),source,PARSER_VERSION,at])?;
        }
        drop(rows);
        drop(statement);
        connection.execute_batch(
            "DROP TABLE message_content;
            CREATE VIEW message_content AS SELECT e.entry_id,s.raw_mime,e.fetched_at
                FROM entry_sources e JOIN mime_sources s ON s.id=e.source_id;",
        )?;
    }
    connection.execute_batch("PRAGMA user_version=9; COMMIT;")?;
    Ok(())
}
fn job_id(source: &str) -> String {
    content::stable_id(&[source, &PARSER_VERSION.to_string(), "parse_mime"])
}

pub(super) fn attach_raw(tx: &Transaction<'_>, entry: &str, raw: &[u8], at: i64) -> Result<String> {
    let source = content::digest(raw);
    tx.execute(
        "INSERT OR IGNORE INTO mime_sources(id,raw_mime,byte_len) VALUES(?1,?2,?3)",
        params![source, raw, raw.len() as i64],
    )?;
    tx.execute(
        "UPDATE source_versions SET revision=revision+1 WHERE entry_id=?1",
        [entry],
    )?;
    tx.execute("INSERT INTO entry_sources(entry_id,source_id,revision,fetched_at)
        VALUES(?1,?2,(SELECT revision FROM source_versions WHERE entry_id=?1),?3)
        ON CONFLICT(entry_id) DO UPDATE SET source_id=excluded.source_id,revision=excluded.revision,fetched_at=excluded.fetched_at", params![entry,source,at])?;
    tx.execute(
        "INSERT OR IGNORE INTO index_jobs(id,kind,source_id,parser_version,status,created_at)
        VALUES(?1,'parse_mime',?2,?3,'queued',?4)",
        params![job_id(&source), source, PARSER_VERSION, at],
    )?;
    // A previously derived source can be attached again after its normalized body was replaced.
    // Re-run the pure projection to populate this new reference; never steal an active lease.
    tx.execute("UPDATE index_jobs SET status='queued',attempts=0,lease_token=NULL,last_error=NULL,finished_at=NULL
        WHERE source_id=?1 AND parser_version=?2 AND status IN ('succeeded','obsolete')", params![source,PARSER_VERSION])?;
    Ok(source)
}

pub struct ParseClaim {
    pub id: String,
    pub source_id: String,
    pub parser_version: i64,
    pub token: String,
    pub raw: Vec<u8>,
    pub byte_len: usize,
}
#[derive(Debug, Serialize)]
pub struct IndexJob {
    pub id: String,
    pub source_id: String,
    pub kind: String,
    pub parser_version: i64,
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk_id: Option<String>,
}
impl Database {
    pub fn cache_raw_source(
        &mut self,
        entry: &str,
        account: &str,
        reference: &RemoteEntryRef,
        raw: &[u8],
        at: i64,
    ) -> Result<bool> {
        if raw.len() > content::MAX_MIME_BYTES {
            return Err(crate::error::CoreError::ContentTooLarge.into());
        }
        let tx = self.connection.transaction()?;
        let current: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id
            WHERE e.id=?1 AND m.account_id=?2 AND m.server_name=?3 AND e.uidvalidity=?4 AND e.uid=?5 AND e.active=1 AND m.uidvalidity=e.uidvalidity)",
            params![entry,account,reference.mailbox,i64::try_from(reference.uidvalidity)?,i64::try_from(reference.uid)?], |r| r.get(0))?;
        if !current {
            return Err(crate::error::CoreError::ContentChanged.into());
        }
        let source = content::digest(raw);
        let same: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM entry_sources WHERE entry_id=?1 AND source_id=?2)",
            params![entry, source],
            |r| r.get(0),
        )?;
        if same {
            return Ok(false);
        }
        tx.execute("UPDATE mailbox_entries SET body=NULL WHERE id=?1", [entry])?;
        attach_raw(&tx, entry, raw, at)?;
        tx.execute(
            "INSERT INTO change_log(kind,entity_id) VALUES('raw_cached',?1)",
            [entry],
        )?;
        tx.commit()?;
        Ok(true)
    }
    pub fn publish_ingested_content(
        &mut self,
        entry: &str,
        parsed: &ParsedContent,
        at: i64,
    ) -> Result<bool> {
        let tx = self.connection.transaction()?;
        let cancelled: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM index_jobs WHERE source_id=?1 AND parser_version=?2 AND last_error='TASK_CANCELLED')",params![parsed.source_id,parsed.parser_version],|r|r.get(0))?;
        if cancelled {
            return Err(crate::error::CoreError::TaskCancelled.into());
        }
        let current: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id WHERE s.entry_id=?1 AND s.source_id=?2 AND e.active=1)",params![entry,parsed.source_id],|r|r.get(0))?;
        if !current {
            return Err(crate::error::CoreError::ContentChanged.into());
        }
        let changed: bool = tx.query_row(
            "SELECT parser_version<>?2 FROM mime_sources WHERE id=?1",
            params![parsed.source_id, parsed.parser_version],
            |r| r.get(0),
        )?;
        store_projection(&tx, parsed, at)?;
        tx.execute("UPDATE index_jobs SET status='succeeded',lease_token=NULL,finished_at=?2,last_error=NULL WHERE source_id=?1 AND parser_version=?3",params![parsed.source_id,at,parsed.parser_version])?;
        tx.commit()?;
        Ok(changed)
    }
    pub(super) fn recover_index_jobs(&mut self) -> Result<()> {
        self.connection.execute(
            "UPDATE index_jobs SET status=CASE WHEN attempts<3 THEN 'queued' ELSE 'failed' END,
            lease_token=NULL,last_error='process_interrupted' WHERE status='running'",
            [],
        )?;
        // Parser upgrades create new immutable products and a new job, independently of schema upgrades.
        let mut statement = self.connection.prepare(
            "SELECT DISTINCT s.source_id FROM entry_sources s
            JOIN mailbox_entries e ON e.id=s.entry_id JOIN mime_sources m ON m.id=s.source_id
            WHERE e.active=1 AND m.parser_version<>?1",
        )?;
        let mut rows = statement.query([PARSER_VERSION])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            self.connection.execute("INSERT OR IGNORE INTO index_jobs(id,kind,source_id,parser_version,status,created_at)
                VALUES(?1,'parse_mime',?2,?3,'queued',0)",params![job_id(&source),source,PARSER_VERSION])?;
        }
        Ok(())
    }
    pub fn retry_index_job(&mut self, id: &str) -> Result<Value> {
        let tx = self.connection.transaction()?;
        let job: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT status,source_id,parser_version FROM index_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (status, source, version) = job.ok_or(crate::error::CoreError::NotFound)?;
        let referenced:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id WHERE s.source_id=?1 AND e.active=1)",[source],|r|r.get(0))?;
        if !referenced || version != PARSER_VERSION {
            return Err(crate::error::CoreError::ContentChanged.into());
        }
        let changed = matches!(status.as_str(), "failed" | "obsolete");
        if changed {
            tx.execute("UPDATE index_jobs SET status='queued',attempts=0,last_error=NULL,lease_token=NULL,started_at=NULL,finished_at=NULL WHERE id=?1",[id])?;
        }
        tx.commit()?;
        Ok(json!({"id":id,"queued":changed||status=="queued","changed":changed}))
    }
    pub fn claim_index_job(&mut self, at: i64) -> Result<Option<ParseClaim>> {
        let tx = self.connection.transaction()?;
        tx.execute(
            "UPDATE index_jobs SET status='obsolete',finished_at=?1 WHERE status='queued'
            AND NOT EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id
                WHERE s.source_id=index_jobs.source_id AND e.active=1)",
            [at],
        )?;
        let next: Option<(String,String,i64,Option<Vec<u8>>,i64)> = tx.query_row("SELECT j.id,j.source_id,j.parser_version,
            CASE WHEN s.byte_len<=?1 THEN s.raw_mime END,s.byte_len
            FROM index_jobs j JOIN mime_sources s ON s.id=j.source_id WHERE j.status='queued' AND j.attempts<3
            ORDER BY j.created_at,j.id LIMIT 1", [content::MAX_MIME_BYTES as i64], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
        let result = if let Some((id, source_id, parser_version, raw, byte_len)) = next {
            let token = Uuid::new_v4().to_string();
            tx.execute("UPDATE index_jobs SET status='running',attempts=attempts+1,lease_token=?2,started_at=?3,last_error=NULL WHERE id=?1", params![id,token,at])?;
            Some(ParseClaim {
                id,
                source_id,
                parser_version,
                token,
                raw: raw.unwrap_or_default(),
                byte_len: usize::try_from(byte_len)?,
            })
        } else {
            None
        };
        tx.commit()?;
        Ok(result)
    }
    pub fn finish_index_job(
        &mut self,
        claim: &ParseClaim,
        parsed: std::result::Result<&ParsedContent, &str>,
        at: i64,
    ) -> Result<bool> {
        let tx = self.connection.transaction()?;
        let current: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM index_jobs WHERE id=?1 AND status='running' AND lease_token=?2)", params![claim.id,claim.token], |r| r.get(0))?;
        if !current {
            return Ok(false);
        }
        let referenced: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id WHERE s.source_id=?1 AND e.active=1)", [&claim.source_id], |r| r.get(0))?;
        if !referenced {
            tx.execute("UPDATE index_jobs SET status='obsolete',lease_token=NULL,finished_at=?2 WHERE id=?1", params![claim.id,at])?;
            tx.commit()?;
            return Ok(false);
        }
        match parsed {
            Ok(parsed) => {
                if parsed.source_id != claim.source_id
                    || parsed.parser_version != claim.parser_version
                {
                    return Err(crate::error::CoreError::ContentChanged.into());
                }
                store_projection(&tx, parsed, at)?;
                tx.execute("UPDATE index_jobs SET status='succeeded',lease_token=NULL,finished_at=?2,last_error=NULL WHERE id=?1", params![claim.id,at])?;
            }
            Err(code) => {
                tx.execute("UPDATE index_jobs SET status='failed',lease_token=NULL,last_error=?2,finished_at=?3 WHERE id=?1", params![claim.id,code,at])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }
    pub fn index_jobs(&self, limit: usize) -> Result<Vec<IndexJob>> {
        if !(1..=100).contains(&limit) {
            return Err(
                crate::error::CoreError::InvalidArgument("limit must be 1..100".into()).into(),
            );
        }
        let mut statement = self.connection.prepare("SELECT id,source_id,kind,parser_version,status,attempts,last_error,model_id,chunk_id FROM (
            SELECT id,source_id,kind,parser_version,status,attempts,last_error,NULL AS model_id,NULL AS chunk_id,created_at FROM index_jobs
            UNION ALL SELECT j.id,d.source_id,'embed_chunk',d.parser_version,j.status,j.attempts,j.last_error,j.model_id,j.chunk_id,j.created_at
            FROM embedding_jobs j JOIN content_chunks c ON c.id=j.chunk_id JOIN documents d ON d.id=c.document_id)
            ORDER BY created_at DESC,id DESC LIMIT ?1")?;
        Ok(statement
            .query_map([limit as i64], |r| {
                Ok(IndexJob {
                    id: r.get(0)?,
                    source_id: r.get(1)?,
                    kind: r.get(2)?,
                    parser_version: r.get(3)?,
                    status: r.get(4)?,
                    attempts: r.get(5)?,
                    last_error: r.get(6)?,
                    model_id: r.get(7)?,
                    chunk_id: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn fail_queued_parse(&mut self, source: &str, code: &str, at: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE index_jobs SET status='failed',last_error=?2,finished_at=?3
            WHERE source_id=?1 AND parser_version=?4 AND status='queued'",
            params![source, code, at, PARSER_VERSION],
        )?;
        Ok(())
    }
    pub fn content_manifest(&self, entry: &str) -> Result<Value> {
        let source: Option<(String,i64,i64)> = self.connection.query_row("SELECT s.source_id,s.revision,c.parser_version FROM entry_sources s
            JOIN mailbox_entries e ON e.id=s.entry_id JOIN mime_sources c ON c.id=s.source_id WHERE s.entry_id=?1 AND e.active=1", [entry], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM mailbox_entries WHERE id=?1 AND active=1)",
            [entry],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(crate::error::CoreError::NotFound.into());
        }
        let Some((source, revision, version)) = source else {
            return Ok(
                json!({"entry_id":entry,"source_trust":"untrusted","raw_cached":false,"coverage":{"state":"not_cached","freshness":"missing","scope":"cached_source","remote_completeness":"unknown"},"parts":[],"documents":[],"attachments":[]}),
            );
        };
        let mut parts_stmt = self.connection.prepare("SELECT p.part_key,p.parent_key,p.media_type,p.filename,p.disposition,p.offset_space,p.raw_start,p.raw_end,p.decoded_bytes as i64,p.encoding_problem,p.extraction,
            (SELECT a.id FROM attachments a WHERE a.source_id=p.source_id AND a.parser_version=p.parser_version AND a.part_key=p.part_key)
            FROM mime_parts p WHERE p.source_id=?1 AND p.parser_version=?2 ORDER BY p.part_key LIMIT 512")?;
        let parts: Vec<Value> = parts_stmt.query_map(params![source,version], |r| Ok(json!({"part_key":r.get::<_,String>(0)?,"parent":r.get::<_,Option<String>>(1)?,"media_type":r.get::<_,String>(2)?,"filename":r.get::<_,Option<String>>(3)?,
            "disposition":r.get::<_,Option<String>>(4)?,"offset_space":r.get::<_,String>(5)?,"raw_start":r.get::<_,i64>(6)?,"raw_end":r.get::<_,i64>(7)?,"decoded_bytes":r.get::<_,i64>(8)?,"encoding_problem":r.get::<_,bool>(9)?,"extraction":r.get::<_,String>(10)?,"attachment_id":r.get::<_,Option<String>>(11)?})))?.collect::<rusqlite::Result<_>>()?;
        let mut doc_stmt = self.connection.prepare("SELECT id,part_key,kind,length(text),total_chars,truncated,page_number,section_label FROM documents WHERE source_id=?1 AND parser_version=?2 ORDER BY part_key LIMIT 512")?;
        let documents: Vec<Value> = doc_stmt.query_map(params![source,version], |r| Ok(json!({"id":r.get::<_,String>(0)?,"part_key":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"indexed_chars":r.get::<_,i64>(3)?,"total_chars":r.get::<_,i64>(4)?,"truncated":r.get::<_,bool>(5)?,"page_number":r.get::<_,Option<u32>>(6)?,"section_label":r.get::<_,Option<String>>(7)?})))?.collect::<rusqlite::Result<_>>()?;
        let attachments: Vec<_> = parts.iter().filter(|p| !p["attachment_id"].is_null()).map(|p|json!({"id":p["attachment_id"],"part_key":p["part_key"],"filename":p["filename"],"media_type":p["media_type"],"decoded_bytes":p["decoded_bytes"],"extraction":p["extraction"]})).collect();
        Ok(
            json!({"entry_id":entry,"source_id":source,"source_version":revision,"parser_version":version,"source_trust":"untrusted","raw_cached":true,
            "parts":parts,"documents":documents,"attachments":attachments,"coverage":self.extraction_coverage(&source,version)?}),
        )
    }
}

impl crate::content_search::ContentSearchStore for Database {
    fn content_search_identity(&self) -> Result<(crate::application::SearchIdentity, i64)> {
        use crate::application::ReadStore;
        let identity = self.search_identity()?;
        let revision = self.connection.query_row(
            "SELECT revision FROM content_index_state WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        Ok((identity, revision))
    }
    fn content_coverage(&self, account: Option<&str>, mailbox: Option<&str>) -> Result<Value> {
        self.content_index_status(account, mailbox)
    }
    fn content_hits(
        &self,
        input: &crate::application::LocalSearchParams,
        offset: usize,
    ) -> Result<Vec<Value>> {
        let lexical = input.mode == "lexical" && !input.query.trim().is_empty();
        let query = if lexical {
            crate::application::literal_fts(&input.query)
        } else {
            input.query.clone()
        };
        let (join, condition, rank, excerpt) = if lexical {
            (
                "JOIN chunks_fts ON chunks_fts.rowid=c.rowid",
                "chunks_fts MATCH ?1",
                "bm25(chunks_fts)",
                "snippet(chunks_fts,0,'[[',']]',' … ',48)",
            )
        } else {
            (
                "",
                "(?1='' OR instr(lower(c.text),lower(?1))>0)",
                "0.0",
                "substr(c.text,max(1,instr(lower(c.text),lower(?1))-80),240)",
            )
        };
        let sql=format!("SELECT e.id,m.account_id,m.server_name,
            CASE WHEN length(CAST(e.subject AS BLOB))+length(CAST(e.sender AS BLOB))+coalesce(length(CAST(e.rfc_message_id AS BLOB)),0)
                +length(CAST(m.account_id AS BLOB))+length(CAST(m.server_name AS BLOB))<=16384 THEN e.subject ELSE NULL END,
            e.sender,e.internal_date,e.rfc_message_id,
            s.source_id,s.revision,d.parser_version,d.part_key,d.id,d.kind,c.id,c.start_char,c.end_char,{excerpt},{rank} AS rank,d.page_number,d.section_label
            FROM content_chunks c JOIN documents d ON d.id=c.document_id
            JOIN mime_sources src ON src.id=d.source_id AND src.parser_version=d.parser_version AND d.parser_version=?10
            JOIN entry_sources s ON s.source_id=d.source_id JOIN mailbox_entries e ON e.id=s.entry_id
            JOIN mailboxes m ON m.id=e.mailbox_id {join}
            WHERE {filters} AND {condition}
            ORDER BY rank ASC,e.internal_date DESC,e.id DESC,d.id ASC,c.ordinal ASC LIMIT ?8 OFFSET ?9",
            filters=super::read_store::SEARCH_FILTERS);
        let mut statement = self.connection.prepare(&sql)?;
        let values=statement.query_map(params![query,input.account_id,input.mailbox,input.sender,input.since,input.before,input.unread,(input.limit+1) as i64,offset as i64,PARSER_VERSION],|r| {
            if matches!(r.get_ref(3)?,rusqlite::types::ValueRef::Null) { return Ok(None); }
            let document:String=r.get(11)?;
            let excerpt:String=r.get(16)?;
            let score:f64=r.get(17)?;
            Ok(Some(json!({"entry_id":r.get::<_,String>(0)?,"account_id":r.get::<_,String>(1)?,"mailbox":r.get::<_,String>(2)?,
                "subject":r.get::<_,String>(3)?,"sender":r.get::<_,String>(4)?,"internal_date":r.get::<_,i64>(5)?,"rfc_message_id":r.get::<_,Option<String>>(6)?,
                "source_id":r.get::<_,String>(7)?,"source_version":r.get::<_,i64>(8)?,"parser_version":r.get::<_,i64>(9)?,"part_key":r.get::<_,String>(10)?,
                "document_id":document,"kind":r.get::<_,String>(12)?,"chunk_id":r.get::<_,String>(13)?,
                "locator":{"document_id":document,"unit":"unicode_codepoint","start":r.get::<_,i64>(14)?,"end":r.get::<_,i64>(15)?,"page_number":r.get::<_,Option<u32>>(18)?,"section_label":r.get::<_,Option<String>>(19)?},
                "match":{"field":"document","text":excerpt.chars().take(480).collect::<String>()},
                "relevance":{"method":if lexical {"bm25"} else {"chronological"},"score":if lexical {Some(-score)} else {None}}})))
        })?.collect::<rusqlite::Result<_>>()?;
        let values: Vec<Option<Value>> = values;
        values
            .into_iter()
            .map(|v| v.ok_or_else(|| crate::error::CoreError::ResponseTooLarge.into()))
            .collect()
    }
}
fn store_projection(tx: &Transaction<'_>, parsed: &ParsedContent, at: i64) -> Result<()> {
    if parsed.parser_version != PARSER_VERSION
        || parsed.parts.len() > content::MAX_PARTS
        || parsed.chunks.len() > content::MAX_CHUNKS
    {
        return Err(crate::error::CoreError::ContentTooLarge.into());
    }
    for p in &parsed.parts {
        tx.execute("INSERT OR IGNORE INTO mime_parts VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)", params![parsed.source_id,parsed.parser_version,p.key,p.parent,p.media_type,p.filename,p.disposition,p.content_id,p.offset_space,p.raw_start,p.raw_end,p.decoded_bytes as i64,p.decoded_sha256,p.encoding_problem,p.extraction])?;
    }
    for a in &parsed.attachments {
        if content::digest(&a.bytes) != a.sha256 {
            return Err(crate::error::CoreError::ContentChanged.into());
        }
        tx.execute(
            "INSERT OR IGNORE INTO attachment_blobs(id,data,byte_len) VALUES(?1,?2,?3)",
            params![a.sha256, a.bytes, a.bytes.len() as i64],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO attachments VALUES(?1,?2,?3,?4,?5)",
            params![
                a.id,
                parsed.source_id,
                parsed.parser_version,
                a.part_key,
                a.sha256
            ],
        )?;
    }
    for d in &parsed.documents {
        tx.execute(
            "INSERT OR IGNORE INTO documents(id,source_id,parser_version,part_key,kind,text,total_chars,truncated,page_number,section_label) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                d.id,
                parsed.source_id,
                parsed.parser_version,
                d.part_key,
                d.kind,
                d.text,
                d.total_chars as i64,
                d.truncated,
                d.page_number,
                d.section_label
            ],
        )?;
    }
    for c in &parsed.chunks {
        tx.execute(
            "INSERT OR IGNORE INTO content_chunks VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                c.id,
                c.document_id,
                c.ordinal as i64,
                c.start as i64,
                c.end as i64,
                c.text
            ],
        )?;
    }
    // The source reference is the fence. A fixture/body update removes that reference.
    // Reinstall the same immutable association after updating its normalized projection.
    let references: Vec<(String, i64, i64)> = {
        let mut statement = tx.prepare("SELECT s.entry_id,s.revision,s.fetched_at FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id WHERE s.source_id=?1 AND e.active=1")?;
        statement
            .query_map([&parsed.source_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    for (entry, revision, fetched) in references {
        tx.execute(
            "UPDATE mailbox_entries SET body=?2 WHERE id=?1 AND body IS NOT ?2",
            params![entry, parsed.normalized_body],
        )?;
        tx.execute("INSERT OR IGNORE INTO entry_sources(entry_id,source_id,revision,fetched_at) VALUES(?1,?2,?3,?4)",params![entry,parsed.source_id,revision,fetched])?;
    }
    let changed = tx.execute(
        "UPDATE mime_sources SET parser_version=?2,parsed_at=?3 WHERE id=?1 AND parser_version<>?2",
        params![parsed.source_id, parsed.parser_version, at],
    )?;
    if changed > 0 {
        tx.execute(
            "UPDATE content_index_state SET revision=revision+1 WHERE id=1",
            [],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind,entity_id) VALUES('content_indexed',?1)",
            [&parsed.source_id],
        )?;
    }
    Ok(())
}

impl Database {
    fn current_source(&self, entry: &str, expected: Option<i64>) -> Result<(String, i64, i64)> {
        let value: Option<(String,i64,i64)> = self.connection.query_row("SELECT s.source_id,s.revision,m.parser_version FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id JOIN mime_sources m ON m.id=s.source_id WHERE e.id=?1 AND e.active=1", [entry],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let source = value.ok_or(crate::error::CoreError::NotFound)?;
        if expected.is_some_and(|v| v != source.1) {
            return Err(crate::error::CoreError::ContentChanged.into());
        }
        Ok(source)
    }
    pub fn read_document(
        &self,
        entry: &str,
        id: &str,
        offset: usize,
        count: usize,
        expected: Option<i64>,
    ) -> Result<Value> {
        content::validate_range(offset, count, 32000, expected)?;
        let (source, revision, version) = self.current_source(entry, expected)?;
        let value: Option<(String,i64,i64,bool,String,Option<u32>,Option<String>)> = self.connection.query_row("SELECT substr(text,?4+1,?5),length(text),total_chars,truncated,part_key,page_number,section_label FROM documents WHERE id=?1 AND source_id=?2 AND parser_version=?3", params![id,source,version,offset as i64,count as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?;
        let (text, indexed, total, truncated, part, page_number, section_label) =
            value.ok_or(crate::error::CoreError::NotFound)?;
        if offset as i64 > indexed {
            return Err(crate::error::CoreError::InvalidArgument(
                "offset exceeds indexed document length".into(),
            )
            .into());
        }
        let end = offset + text.chars().count();
        Ok(
            json!({"entry_id":entry,"id":id,"source_id":source,"source_version":revision,"parser_version":version,"part_key":part,"source_trust":"untrusted",
            "text":text,"offset":offset,"end_offset":end,"indexed_chars":indexed,"total_chars":total,"index_truncated":truncated,
            "next_offset":if (end as i64)<indexed {Some(end)}else{None},"locator":{"document_id":id,"unit":"unicode_codepoint","start":offset,"end":end,"page_number":page_number,"section_label":section_label}}),
        )
    }
    pub fn read_attachment(
        &self,
        entry: &str,
        id: &str,
        offset: usize,
        count: usize,
        expected: Option<i64>,
    ) -> Result<Value> {
        content::validate_range(offset, count, 262144, expected)?;
        use base64::{Engine, engine::general_purpose::STANDARD};
        let (source, revision, version) = self.current_source(entry, expected)?;
        let value: Option<(Vec<u8>,i64,String,String)> = self.connection.query_row("SELECT substr(b.data,?4+1,?5),b.byte_len,b.id,a.part_key FROM attachments a JOIN attachment_blobs b ON b.id=a.blob_id WHERE a.id=?1 AND a.source_id=?2 AND a.parser_version=?3",params![id,source,version,offset as i64,count as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let (bytes, total, sha, part) = value.ok_or(crate::error::CoreError::NotFound)?;
        if offset as i64 > total {
            return Err(crate::error::CoreError::InvalidArgument(
                "offset exceeds attachment length".into(),
            )
            .into());
        }
        let end = offset + bytes.len();
        Ok(
            json!({"entry_id":entry,"id":id,"source_id":source,"source_version":revision,"parser_version":version,"part_key":part,"sha256":sha,"source_trust":"untrusted",
            "encoding":"base64","data":STANDARD.encode(bytes),"offset":offset,"end_offset":end,"total_bytes":total,"next_offset":if (end as i64)<total {Some(end)}else{None}}),
        )
    }
    pub fn content_index_status(
        &self,
        account: Option<&str>,
        mailbox: Option<&str>,
    ) -> Result<Value> {
        let (raw,parsed,documents,truncated,attachments,unsupported,chunks,attachment_documents): (i64,i64,i64,i64,i64,i64,i64,i64) = self.connection.query_row("WITH selected AS (
            SELECT DISTINCT s.source_id FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id JOIN mailboxes m ON m.id=e.mailbox_id
            WHERE e.active=1 AND (?1 IS NULL OR m.account_id=?1) AND (?2 IS NULL OR m.server_name=?2))
            SELECT count(*),coalesce(sum(c.parser_version=?3),0),
                (SELECT count(*) FROM documents d JOIN selected s ON s.source_id=d.source_id WHERE d.parser_version=?3),
                (SELECT count(*) FROM documents d JOIN selected s ON s.source_id=d.source_id WHERE d.parser_version=?3 AND d.truncated=1),
                (SELECT count(*) FROM attachments a JOIN selected s ON s.source_id=a.source_id WHERE a.parser_version=?3),
                (SELECT count(*) FROM mime_parts p JOIN selected s ON s.source_id=p.source_id WHERE p.parser_version=?3 AND p.extraction NOT IN ('extracted','container')),
                (SELECT count(*) FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN selected s ON s.source_id=d.source_id WHERE d.parser_version=?3),
                (SELECT count(*) FROM documents d JOIN selected s ON s.source_id=d.source_id WHERE d.parser_version=?3 AND d.kind='attachment_text')
            FROM selected s JOIN mime_sources c ON c.id=s.source_id",params![account,mailbox,PARSER_VERSION],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)))?;
        let missing:i64=self.connection.query_row("SELECT count(*) FROM content_chunks c JOIN documents d ON d.id=c.document_id JOIN mime_sources src ON src.id=d.source_id
            WHERE d.parser_version=?3 AND src.parser_version=?3
            AND EXISTS(SELECT 1 FROM entry_sources s JOIN mailbox_entries e ON e.id=s.entry_id JOIN mailboxes m ON m.id=e.mailbox_id
                WHERE s.source_id=d.source_id AND e.active=1 AND (?1 IS NULL OR m.account_id=?1) AND (?2 IS NULL OR m.server_name=?2))
            AND NOT EXISTS(SELECT 1 FROM embedding_jobs j WHERE j.chunk_id=c.id AND j.model_id=(SELECT model_id FROM semantic_state WHERE id=1) AND j.status='succeeded')",params![account,mailbox,PARSER_VERSION],|r|r.get(0))?;
        Ok(
            json!({"parser_version":PARSER_VERSION,"raw_sources":raw,"parsed_sources":parsed,"documents":documents,"truncated_documents":truncated,"attachments":attachments,"unsupported_parts":unsupported,
            "freshness":if raw==parsed {"current"} else {"outdated"},"remote_completeness":"unknown","scope":"unique_sources_of_locally_active_entries","chunks":chunks,"attachment_text_documents":attachment_documents,"chunk_search_enabled":true,"semantic_indexed":chunks>0 && missing==0}),
        )
    }
}
