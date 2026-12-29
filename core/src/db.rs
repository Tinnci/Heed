use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::model::{
    BodyPage, Change, FixtureEntry, FixtureSnapshot, InteractionEvent, InteractionPage,
    MessageDetail, MessagePage, MessageSummary, PriorityItem, PriorityPage, SetSeenOperation,
    StoredSubmission, SubmissionRecord, SubmitDraft, SyncReport, SyncStatus,
};
use crate::priority::{self, PriorityFeatures, PriorityScore};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[path = "analysis_store.rs"]
mod analysis_store;
#[path = "content_store.rs"]
mod content_store;
#[path = "conversation_store.rs"]
mod conversation_store;
#[path = "db_priority.rs"]
mod db_priority;
#[path = "db_submissions.rs"]
mod db_submissions;
#[path = "derived_control_store.rs"]
mod derived_control_store;
#[path = "evidence_store.rs"]
mod evidence_store;
#[path = "local_store.rs"]
mod local_store;
#[path = "move_approval_store.rs"]
mod move_approval_store;
#[path = "read_store.rs"]
mod read_store;
#[path = "seen_store.rs"]
mod seen_store;
#[path = "semantic_store.rs"]
mod semantic_store;
#[path = "storage_lifecycle_store.rs"]
mod storage_lifecycle_store;
pub use crate::application::{LocalSearchParams, ReadMessageParams};
pub use content_store::{IndexJob, ParseClaim};
pub use semantic_store::{EmbeddingClaim, VectorRow};

pub struct Database {
    connection: Connection,
    _profile_lock: Option<File>,
}

#[derive(Debug)]
pub struct RemoteEntryRef {
    pub mailbox: String,
    pub uidvalidity: u64,
    pub uid: u64,
}

pub use crate::sync_service::{MailboxSyncState, ScanToken};

#[derive(Serialize, Deserialize)]
struct Cursor {
    version: u8,
    internal_date: i64,
    id: String,
}

#[derive(Serialize, Deserialize)]
struct PriorityCursor {
    version: u8,
    source_revision: i64,
    score: i32,
    internal_date: i64,
    id: String,
}

#[derive(Default)]
struct SenderStats {
    opened: u32,
    positive: u32,
    negative: u32,
}

struct ExistingEntry {
    id: String,
    internal_date: i64,
    sender: String,
    subject: String,
    rfc_message_id: Option<String>,
    in_reply_to: Option<String>,
    references_json: Option<String>,
    flags: String,
    body: Option<String>,
    active: bool,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let parent = path
            .parent()
            .filter(|value| !value.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let canonical_path = if path.exists() {
            std::fs::canonicalize(path)?
        } else {
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "database path has no filename")
            })?;
            std::fs::canonicalize(parent)?.join(name)
        };
        let mut lock_name = canonical_path.as_os_str().to_os_string();
        lock_name.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_name)?;
        lock.try_lock().map_err(|error| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("profile database is already in use: {error}"),
            )
        })?;
        let mut database = Self::from_connection(Connection::open(&canonical_path)?)?;
        database._profile_lock = Some(lock);
        database.recover_interrupted_syncs()?;
        database.recover_interrupted_set_seen()?;
        database.recover_index_jobs()?;
        database.recover_embedding_jobs()?;
        database.recover_analysis_jobs()?;
        Ok(database)
    }

    /// A standalone consistent SQLite snapshot, including WAL contents. Caller owns
    /// the source profile lock. Reserve the destination exclusively before SQLite writes.
    pub fn backup_to(&self, destination: &Path) -> Result<()> {
        let path = destination.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "backup path must be UTF-8")
        })?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(destination)?;
        let result = (|| -> Result<()> {
            self.connection.execute("VACUUM INTO ?1", [path])?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        if result.is_err() {
            let _ = std::fs::remove_file(destination);
        }
        result
    }

    /// Back up the open profile without accepting a caller-controlled destination.
    pub fn backup_profile(&self) -> Result<std::path::PathBuf> {
        self.profile_backup_plan()?
            .run(crate::maintenance::BACKUP_WALL_TIME)
    }
    pub fn profile_backup_plan(&self) -> Result<crate::maintenance::ProfileBackup> {
        if self._profile_lock.is_none() {
            return Err(io::Error::other("backup requires an owned file profile").into());
        }
        let source = self
            .connection
            .path()
            .ok_or_else(|| io::Error::other("missing database path"))?;
        Ok(crate::maintenance::ProfileBackup::new(
            Path::new(source).to_path_buf(),
        ))
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(connection: Connection) -> Result<Self> {
        connection.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > 19 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "database schema is newer than this core",
            )
            .into());
        }
        connection.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        if version == 0 {
            connection.execute_batch(
                "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS accounts (
                 id TEXT PRIMARY KEY
             );
             CREATE TABLE IF NOT EXISTS mailboxes (
                 id TEXT PRIMARY KEY,
                 account_id TEXT NOT NULL REFERENCES accounts(id),
                 server_name TEXT NOT NULL,
                 uidvalidity INTEGER NOT NULL,
                 uidnext INTEGER NOT NULL,
                 highest_modseq TEXT,
                 sync_generation INTEGER NOT NULL DEFAULT 0,
                 UNIQUE(account_id, server_name)
             );
             CREATE TABLE IF NOT EXISTS mailbox_entries (
                 id TEXT PRIMARY KEY,
                 mailbox_id TEXT NOT NULL REFERENCES mailboxes(id),
                 uidvalidity INTEGER NOT NULL,
                 uid INTEGER NOT NULL,
                 internal_date INTEGER NOT NULL,
                 sender TEXT NOT NULL,
                 subject TEXT NOT NULL,
                 rfc_message_id TEXT,
                 flags TEXT NOT NULL,
                 body TEXT,
                 active INTEGER NOT NULL DEFAULT 1,
                 seen_generation INTEGER NOT NULL,
                 UNIQUE(mailbox_id, uidvalidity, uid)
             );
             CREATE INDEX IF NOT EXISTS entries_list_idx
                 ON mailbox_entries(active, internal_date DESC, id DESC);
             CREATE TABLE IF NOT EXISTS operation_outbox (
                 id TEXT PRIMARY KEY,
                 command_id TEXT NOT NULL UNIQUE,
                 entry_id TEXT NOT NULL REFERENCES mailbox_entries(id),
                 desired_state TEXT NOT NULL,
                 status TEXT NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS submissions (
                 id TEXT PRIMARY KEY,
                 mime_sha256 TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 status TEXT NOT NULL,
                 sent_copy_status TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS interaction_events (
                 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                 occurred_at INTEGER NOT NULL,
                 entry_id TEXT NOT NULL,
                 kind TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS change_log (
                 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 entity_id TEXT NOT NULL
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
                 subject, sender, body,
                 content='mailbox_entries', content_rowid='rowid'
             );
             CREATE TRIGGER IF NOT EXISTS entries_ai AFTER INSERT ON mailbox_entries BEGIN
                 INSERT INTO entries_fts(rowid, subject, sender, body)
                 VALUES (new.rowid, new.subject, new.sender, new.body);
             END;
             CREATE TRIGGER IF NOT EXISTS entries_ad AFTER DELETE ON mailbox_entries BEGIN
                 INSERT INTO entries_fts(entries_fts, rowid, subject, sender, body)
                 VALUES ('delete', old.rowid, old.subject, old.sender, old.body);
             END;
             CREATE TRIGGER IF NOT EXISTS entries_au AFTER UPDATE ON mailbox_entries BEGIN
                 INSERT INTO entries_fts(entries_fts, rowid, subject, sender, body)
                 VALUES ('delete', old.rowid, old.subject, old.sender, old.body);
                 INSERT INTO entries_fts(rowid, subject, sender, body)
                 VALUES (new.rowid, new.subject, new.sender, new.body);
             END;
             PRAGMA user_version = 1;",
            )?;
        }
        if version < 2 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE message_content (
                     entry_id TEXT PRIMARY KEY REFERENCES mailbox_entries(id),
                     raw_mime BLOB NOT NULL,
                     fetched_at INTEGER NOT NULL
                 );
                 PRAGMA user_version = 2;
                 COMMIT;",
            )?;
        }
        if version < 3 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 ALTER TABLE mailboxes ADD COLUMN scan_in_progress INTEGER NOT NULL DEFAULT 0;
                 DROP TRIGGER entries_au;
                 CREATE TRIGGER entries_au AFTER UPDATE OF sender, subject, body ON mailbox_entries
                 WHEN old.sender IS NOT new.sender OR old.subject IS NOT new.subject
                   OR old.body IS NOT new.body BEGIN
                     INSERT INTO entries_fts(entries_fts, rowid, subject, sender, body)
                     VALUES ('delete', old.rowid, old.subject, old.sender, old.body);
                     INSERT INTO entries_fts(rowid, subject, sender, body)
                     VALUES (new.rowid, new.subject, new.sender, new.body);
                 END;
                 PRAGMA user_version = 3;
                 COMMIT;",
            )?;
        }
        if version < 4 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 ALTER TABLE submissions ADD COLUMN command_id TEXT;
                 ALTER TABLE submissions ADD COLUMN account_id TEXT;
                 ALTER TABLE submissions ADD COLUMN intent_sha256 TEXT;
                 ALTER TABLE submissions ADD COLUMN created_at INTEGER;
                 ALTER TABLE submissions ADD COLUMN response_code TEXT;
                 CREATE UNIQUE INDEX submissions_command_id_idx ON submissions(command_id);
                 CREATE TABLE submission_payload (
                     submission_id TEXT PRIMARY KEY REFERENCES submissions(id),
                     envelope_from TEXT NOT NULL,
                     recipients_json TEXT NOT NULL,
                     raw_mime BLOB NOT NULL
                 );
                 PRAGMA user_version = 4;
                 COMMIT;",
            )?;
        }
        if version < 5 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS priority_state (
                     id INTEGER PRIMARY KEY CHECK(id = 1),
                     revision INTEGER NOT NULL,
                     built_revision INTEGER NOT NULL,
                     built_at INTEGER NOT NULL
                 );
                 INSERT INTO priority_state(id, revision, built_revision, built_at) VALUES (1, 0, -1, 0)
                     ON CONFLICT(id) DO NOTHING;
                 CREATE TABLE IF NOT EXISTS priority_scores (
                     entry_id TEXT PRIMARY KEY REFERENCES mailbox_entries(id),
                     feature_version INTEGER NOT NULL,
                     model_version INTEGER NOT NULL,
                     score INTEGER NOT NULL,
                     features_json TEXT NOT NULL,
                     reasons_json TEXT NOT NULL,
                     source_revision INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS priority_score_sort_idx ON priority_scores(score DESC, entry_id DESC);
                 CREATE TRIGGER IF NOT EXISTS priority_entry_ai AFTER INSERT ON mailbox_entries BEGIN
                     UPDATE priority_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS priority_entry_ad AFTER DELETE ON mailbox_entries BEGIN
                     UPDATE priority_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS priority_entry_au
                 AFTER UPDATE OF sender, internal_date, flags, active ON mailbox_entries
                 WHEN old.sender IS NOT new.sender OR old.internal_date IS NOT new.internal_date
                   OR old.flags IS NOT new.flags OR old.active IS NOT new.active BEGIN
                     UPDATE priority_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS priority_interaction_ai AFTER INSERT ON interaction_events
                 WHEN new.kind IN ('opened', 'priority_up', 'priority_down') BEGIN
                     UPDATE priority_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS priority_outbox_ai AFTER INSERT ON operation_outbox BEGIN
                     UPDATE priority_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS priority_outbox_au AFTER UPDATE OF status, desired_state ON operation_outbox
                 WHEN old.status IS NOT new.status OR old.desired_state IS NOT new.desired_state BEGIN
                     UPDATE priority_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 PRAGMA user_version = 5;
                 COMMIT;",
            )?;
        }
        if version < 6 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 ALTER TABLE mailboxes ADD COLUMN history_cursor_uid INTEGER NOT NULL DEFAULT 1;
                 PRAGMA user_version = 6;
                 COMMIT;",
            )?;
        }
        if version < 7 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS sync_status (
                     account_id TEXT NOT NULL,
                     mailbox TEXT NOT NULL,
                     phase TEXT NOT NULL,
                     last_started_at INTEGER,
                     last_success_at INTEGER,
                     last_error_at INTEGER,
                     error_code TEXT,
                     next_attempt_at INTEGER,
                     last_report_json TEXT,
                     PRIMARY KEY(account_id, mailbox)
                 );
                 PRAGMA user_version = 7;
                 COMMIT;",
            )?;
        }
        if version < 8 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS search_state (
                     id INTEGER PRIMARY KEY CHECK(id = 1),
                     profile_id TEXT NOT NULL,
                     revision INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE IF NOT EXISTS content_versions (
                     entry_id TEXT PRIMARY KEY REFERENCES mailbox_entries(id) ON DELETE CASCADE,
                     revision INTEGER NOT NULL DEFAULT 1
                 );
                 INSERT OR IGNORE INTO content_versions(entry_id) SELECT id FROM mailbox_entries;
                 CREATE TRIGGER IF NOT EXISTS read_entry_ai AFTER INSERT ON mailbox_entries BEGIN
                     UPDATE search_state SET revision = revision + 1 WHERE id = 1;
                     INSERT INTO content_versions(entry_id) VALUES (new.id);
                 END;
                 CREATE TRIGGER IF NOT EXISTS read_entry_ad AFTER DELETE ON mailbox_entries BEGIN
                     UPDATE search_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS read_entry_au
                 AFTER UPDATE OF subject,sender,body,internal_date,flags,active,rfc_message_id ON mailbox_entries
                 WHEN old.subject IS NOT new.subject OR old.sender IS NOT new.sender
                   OR old.body IS NOT new.body OR old.internal_date IS NOT new.internal_date
                   OR old.flags IS NOT new.flags OR old.active IS NOT new.active
                   OR old.rfc_message_id IS NOT new.rfc_message_id BEGIN
                     UPDATE search_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS read_content_au AFTER UPDATE OF body ON mailbox_entries
                 WHEN old.body IS NOT new.body BEGIN
                     UPDATE content_versions SET revision = revision + 1 WHERE entry_id = new.id;
                 END;
                 CREATE TRIGGER IF NOT EXISTS read_outbox_ai AFTER INSERT ON operation_outbox
                 WHEN new.status IN ('pending','in_flight','outcome_unknown') BEGIN
                     UPDATE search_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS read_outbox_ad AFTER DELETE ON operation_outbox
                 WHEN old.status IN ('pending','in_flight','outcome_unknown') BEGIN
                     UPDATE search_state SET revision = revision + 1 WHERE id = 1;
                 END;
                 CREATE TRIGGER IF NOT EXISTS read_outbox_au AFTER UPDATE OF status,desired_state ON operation_outbox
                 WHEN (old.status IN ('pending','in_flight','outcome_unknown')) !=
                      (new.status IN ('pending','in_flight','outcome_unknown'))
                   OR (old.desired_state IS NOT new.desired_state AND
                       (old.status IN ('pending','in_flight','outcome_unknown') OR
                        new.status IN ('pending','in_flight','outcome_unknown'))) BEGIN
                     UPDATE search_state SET revision = revision + 1 WHERE id = 1;
                 END;"
            )?;
            connection.execute(
                "INSERT OR IGNORE INTO search_state(id,profile_id) VALUES (1,?1)",
                [Uuid::new_v4().to_string()],
            )?;
            connection.execute_batch("PRAGMA user_version = 8; COMMIT;")?;
        }
        if version < 9 {
            content_store::migrate(&connection)?;
        }
        if version < 10 {
            semantic_store::migrate(&connection)?;
        }
        if version < 11 {
            seen_store::migrate(&connection)?;
        }
        if version < 12 {
            connection.execute_batch("BEGIN IMMEDIATE;")?;
            let has_page: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('documents') WHERE name='page_number')", [], |r| r.get(0))?;
            if !has_page {
                connection
                    .execute_batch("ALTER TABLE documents ADD COLUMN page_number INTEGER;")?;
            }
            connection.execute_batch("PRAGMA user_version=12; COMMIT;")?;
        }
        if version < 13 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS background_indexing_state(
                    id INTEGER PRIMARY KEY CHECK(id=1),
                    paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0,1))
                );
                INSERT OR IGNORE INTO background_indexing_state(id) VALUES(1);
                PRAGMA user_version=13; COMMIT;",
            )?;
        }
        if version < 14 {
            analysis_store::migrate(&connection)?;
        }
        if version < 15 {
            analysis_store::migrate_tasks(&connection)?;
        }
        if version < 16 {
            connection.execute_batch("BEGIN IMMEDIATE;")?;
            let has_label: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('documents') WHERE name='section_label')", [], |r| r.get(0))?;
            if !has_label {
                connection.execute_batch("ALTER TABLE documents ADD COLUMN section_label TEXT;")?;
            }
            connection.execute_batch("PRAGMA user_version=16; COMMIT;")?;
        }
        if version < 17 {
            move_approval_store::migrate(&connection)?;
        }
        if version < 18 {
            connection.execute_batch("BEGIN IMMEDIATE;")?;
            let has_in_reply_to: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('mailbox_entries') WHERE name='in_reply_to')",
                [],
                |r| r.get(0),
            )?;
            if !has_in_reply_to {
                connection
                    .execute_batch("ALTER TABLE mailbox_entries ADD COLUMN in_reply_to TEXT;")?;
            }
            let has_references_json: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('mailbox_entries') WHERE name='references_json')",
                [],
                |r| r.get(0),
            )?;
            if !has_references_json {
                connection.execute_batch(
                    "ALTER TABLE mailbox_entries ADD COLUMN references_json TEXT;",
                )?;
            }
            connection.execute_batch("PRAGMA user_version=18; COMMIT;")?;
        }
        if version < 19 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts_trigram USING fts5(
                     sender, subject, body,
                     content='mailbox_entries', content_rowid='rowid',
                     tokenize='trigram'
                 );
                 CREATE TRIGGER IF NOT EXISTS entries_trigram_ai AFTER INSERT ON mailbox_entries BEGIN
                     INSERT INTO entries_fts_trigram(rowid, sender, subject, body)
                     VALUES (new.rowid, new.sender, new.subject, new.body);
                 END;
                 CREATE TRIGGER IF NOT EXISTS entries_trigram_ad AFTER DELETE ON mailbox_entries BEGIN
                     INSERT INTO entries_fts_trigram(entries_fts_trigram, rowid, sender, subject, body)
                     VALUES ('delete', old.rowid, old.sender, old.subject, old.body);
                 END;
                 CREATE TRIGGER IF NOT EXISTS entries_trigram_au
                 AFTER UPDATE OF sender, subject, body ON mailbox_entries
                 WHEN old.sender IS NOT new.sender OR old.subject IS NOT new.subject
                   OR old.body IS NOT new.body BEGIN
                     INSERT INTO entries_fts_trigram(entries_fts_trigram, rowid, sender, subject, body)
                     VALUES ('delete', old.rowid, old.sender, old.subject, old.body);
                     INSERT INTO entries_fts_trigram(rowid, sender, subject, body)
                     VALUES (new.rowid, new.sender, new.subject, new.body);
                 END;
                 INSERT INTO entries_fts_trigram(entries_fts_trigram) VALUES('rebuild');
                 PRAGMA user_version=19;
                 COMMIT;",
            )?;
        }
        storage_lifecycle_store::migrate(&connection)?;
        connection.execute_batch(
            "CREATE INDEX IF NOT EXISTS outbox_active_entry_idx
                 ON operation_outbox(entry_id, queue_sequence DESC, desired_state)
                 WHERE status IN ('pending', 'in_flight', 'outcome_unknown');
             CREATE INDEX IF NOT EXISTS entries_mailbox_counts_idx
                 ON mailbox_entries(mailbox_id, active, flags, id);",
        )?;
        Ok(Self {
            connection,
            _profile_lock: None,
        })
    }

    fn recover_interrupted_syncs(&mut self) -> Result<()> {
        let tx = self.connection.transaction()?;
        let interrupted: Vec<(String, String)> = {
            let mut statement =
                tx.prepare("SELECT account_id, mailbox FROM sync_status WHERE phase = 'running'")?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        for (account_id, mailbox) in interrupted {
            tx.execute("UPDATE sync_status SET phase = 'interrupted', error_code = 'process_interrupted', next_attempt_at = NULL WHERE account_id = ?1 AND mailbox = ?2",
                params![account_id, mailbox])?;
            tx.execute(
                "INSERT INTO change_log(kind, entity_id) VALUES ('sync_status_updated', ?1)",
                [&account_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn recover_interrupted_set_seen(&mut self) -> Result<()> {
        let tx = self.connection.transaction()?;
        let ids: Vec<String> = {
            let mut statement =
                tx.prepare("SELECT id FROM operation_outbox WHERE status = 'in_flight'")?;
            statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for id in ids {
            tx.execute(
                "UPDATE operation_outbox SET status = 'outcome_unknown' WHERE id = ?1",
                [&id],
            )?;
            tx.execute(
                "INSERT INTO change_log(kind, entity_id) VALUES ('operation_updated', ?1)",
                [&id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_sync_status(&self, account_id: &str, mailbox: &str) -> Result<Option<SyncStatus>> {
        type SyncStatusRow = (
            String,
            String,
            String,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<String>,
            Option<i64>,
            Option<String>,
        );
        let row: Option<SyncStatusRow> = self.connection.query_row(
            "SELECT account_id, mailbox, phase, last_started_at, last_success_at, last_error_at, error_code, next_attempt_at, last_report_json FROM sync_status WHERE account_id = ?1 AND mailbox = ?2",
            params![account_id, mailbox],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?)),
        ).optional()?;
        row.map(
            |(
                account_id,
                mailbox,
                phase,
                last_started_at,
                last_success_at,
                last_error_at,
                error_code,
                next_attempt_at,
                report,
            )| {
                Ok(SyncStatus {
                    account_id,
                    mailbox,
                    phase,
                    last_started_at,
                    last_success_at,
                    last_error_at,
                    error_code,
                    next_attempt_at,
                    last_report: report
                        .map(|value| serde_json::from_str(&value))
                        .transpose()?,
                })
            },
        )
        .transpose()
    }

    pub fn begin_sync_attempt(&mut self, account_id: &str, mailbox: &str, at: i64) -> Result<()> {
        if account_id.is_empty() || mailbox.is_empty() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "missing sync identity").into(),
            );
        }
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT INTO accounts(id) VALUES (?1) ON CONFLICT(id) DO NOTHING",
            [account_id],
        )?;
        tx.execute(
            "INSERT INTO sync_status(account_id, mailbox, phase, last_started_at, error_code, next_attempt_at)
             VALUES (?1, ?2, 'running', ?3, NULL, NULL)
             ON CONFLICT(account_id, mailbox) DO UPDATE SET phase = 'running', last_started_at = excluded.last_started_at,
             error_code = NULL, next_attempt_at = NULL",
            params![account_id, mailbox, at],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('sync_status_updated', ?1)",
            [account_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_sync_attempt(
        &mut self,
        account_id: &str,
        mailbox: &str,
        at: i64,
        next_attempt_at: Option<i64>,
        result: std::result::Result<&SyncReport, &str>,
    ) -> Result<()> {
        let tx = self.connection.transaction()?;
        let changed = match result {
            Ok(report) => tx.execute(
                "UPDATE sync_status SET phase = 'idle', last_success_at = ?3, last_error_at = NULL,
                 error_code = NULL, next_attempt_at = ?4, last_report_json = ?5
                 WHERE account_id = ?1 AND mailbox = ?2 AND phase = 'running'",
                params![
                    account_id,
                    mailbox,
                    at,
                    next_attempt_at,
                    serde_json::to_string(report)?
                ],
            )?,
            Err(code) => tx.execute(
                "UPDATE sync_status SET phase = 'error', last_error_at = ?3, error_code = ?4,
                 next_attempt_at = ?5 WHERE account_id = ?1 AND mailbox = ?2 AND phase = 'running'",
                params![account_id, mailbox, at, code, next_attempt_at],
            )?,
        };
        if changed != 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "sync state changed").into());
        }
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('sync_status_updated', ?1)",
            [account_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remote_entry_ref(
        &self,
        entry_id: &str,
        account_id: &str,
    ) -> Result<Option<RemoteEntryRef>> {
        let reference: Option<(String, i64, i64)> = self
            .connection
            .query_row(
                "SELECT m.server_name, e.uidvalidity, e.uid FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE e.id = ?1 AND m.account_id = ?2 AND e.active = 1
               AND e.uidvalidity = m.uidvalidity",
                params![entry_id, account_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        reference
            .map(|(mailbox, uidvalidity, uid)| {
                Ok(RemoteEntryRef {
                    mailbox,
                    uidvalidity: u64::try_from(uidvalidity)?,
                    uid: u64::try_from(uid)?,
                })
            })
            .transpose()
    }

    pub fn store_message_content(
        &mut self,
        entry_id: &str,
        account_id: &str,
        reference: &RemoteEntryRef,
        raw_mime: &[u8],
        body_text: &str,
        fetched_at: i64,
    ) -> Result<bool> {
        const MAX_MIME_BYTES: usize = 25 * 1024 * 1024;
        if raw_mime.len() > MAX_MIME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "message exceeds 25 MiB cache limit",
            )
            .into());
        }
        let tx = self.connection.transaction()?;
        let current: Option<(i64, i64, Option<String>)> = tx
            .query_row(
                "SELECT e.uidvalidity, e.uid, e.body FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE e.id = ?1 AND m.account_id = ?2 AND m.server_name = ?3
               AND e.active = 1 AND e.uidvalidity = m.uidvalidity",
                params![entry_id, account_id, reference.mailbox],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((validity, uid, old_body)) = current else {
            return Err(
                io::Error::new(io::ErrorKind::NotFound, "entry is no longer current").into(),
            );
        };
        if u64::try_from(validity)? != reference.uidvalidity || u64::try_from(uid)? != reference.uid
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "entry identity changed during fetch",
            )
            .into());
        }
        let existing_raw: Option<Vec<u8>> = tx
            .query_row(
                "SELECT raw_mime FROM message_content WHERE entry_id = ?1",
                [entry_id],
                |row| row.get(0),
            )
            .optional()?;
        if existing_raw.as_deref() == Some(raw_mime) && old_body.as_deref() == Some(body_text) {
            return Ok(false);
        }
        tx.execute(
            "UPDATE mailbox_entries SET body=?2 WHERE id=?1",
            params![entry_id, body_text],
        )?;
        content_store::attach_raw(&tx, entry_id, raw_mime, fetched_at)?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('body_cached', ?1)",
            [entry_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Updates only the searchable text body on `mailbox_entries`, leaving `entry_sources`
    /// and `mime_sources` untouched so full raw MIME can still be fetched on demand.
    pub fn update_text_body(&mut self, entry_id: &str, body_text: &str) -> Result<bool> {
        let tx = self.connection.transaction()?;
        let old_body: Option<Option<String>> = tx
            .query_row(
                "SELECT body FROM mailbox_entries WHERE id = ?1 AND active = 1",
                [entry_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(old_body) = old_body else {
            return Ok(false);
        };
        if old_body.as_deref() == Some(body_text) {
            return Ok(false);
        }
        tx.execute(
            "UPDATE mailbox_entries SET body = ?2 WHERE id = ?1",
            params![entry_id, body_text],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('entry_updated', ?1)",
            [entry_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Persists missing `in_reply_to` / `references_json` threading headers on `mailbox_entries`.
    pub fn update_thread_headers(
        &mut self,
        entry_id: &str,
        in_reply_to: Option<&str>,
        references_json: Option<&str>,
    ) -> Result<bool> {
        if in_reply_to.is_none() && references_json.is_none() {
            return Ok(false);
        }
        let tx = self.connection.transaction()?;
        let old: Option<(Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT in_reply_to, references_json FROM mailbox_entries WHERE id = ?1 AND active = 1",
                [entry_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((old_irt, old_refs)) = old else {
            return Ok(false);
        };
        let next_irt = old_irt.as_deref().or(in_reply_to);
        let next_refs = old_refs.as_deref().or(references_json);
        if next_irt == old_irt.as_deref() && next_refs == old_refs.as_deref() {
            return Ok(false);
        }
        tx.execute(
            "UPDATE mailbox_entries SET in_reply_to = ?2, references_json = ?3 WHERE id = ?1",
            params![entry_id, next_irt, next_refs],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('entry_updated', ?1)",
            [entry_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Returns newest-first active entries missing both `body` and `entry_sources`,
    /// along with the total remaining missing count.
    pub fn backfill_body_candidates(
        &self,
        account_id: &str,
        mailbox: &str,
        limit: usize,
    ) -> Result<(Vec<(String, RemoteEntryRef)>, usize)> {
        let missing_before: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2 AND e.active = 1
               AND (e.body IS NULL OR e.body = '')
               AND NOT EXISTS (SELECT 1 FROM entry_sources s WHERE s.entry_id = e.id)",
            params![account_id, mailbox],
            |row| row.get(0),
        )?;
        let mut stmt = self.connection.prepare(
            "SELECT e.id, m.server_name, e.uidvalidity, e.uid
             FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2 AND e.active = 1
               AND (e.body IS NULL OR e.body = '')
               AND NOT EXISTS (SELECT 1 FROM entry_sources s WHERE s.entry_id = e.id)
             ORDER BY e.internal_date DESC, e.uid DESC
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![account_id, mailbox, limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let items = rows
            .into_iter()
            .filter_map(|(entry_id, server_name, uidvalidity, uid)| {
                Some((
                    entry_id,
                    RemoteEntryRef {
                        mailbox: server_name,
                        uidvalidity: u64::try_from(uidvalidity).ok()?,
                        uid: u64::try_from(uid).ok()?,
                    },
                ))
            })
            .collect();
        Ok((items, missing_before.max(0) as usize))
    }

    /// Returns newest-first active entries missing both `in_reply_to` and `references_json`
    /// and without cached `entry_sources`, along with the total remaining count.
    pub fn backfill_header_candidates(
        &self,
        account_id: &str,
        mailbox: &str,
        limit: Option<usize>,
    ) -> Result<(Vec<(String, RemoteEntryRef)>, usize)> {
        let missing_before: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2 AND e.active = 1
               AND e.in_reply_to IS NULL AND e.references_json IS NULL
               AND NOT EXISTS (SELECT 1 FROM entry_sources s WHERE s.entry_id = e.id)",
            params![account_id, mailbox],
            |row| row.get(0),
        )?;
        let sql_limit = limit.map_or(i64::MAX, |n| n as i64);
        let mut stmt = self.connection.prepare(
            "SELECT e.id, m.server_name, e.uidvalidity, e.uid
             FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2 AND e.active = 1
               AND e.in_reply_to IS NULL AND e.references_json IS NULL
               AND NOT EXISTS (SELECT 1 FROM entry_sources s WHERE s.entry_id = e.id)
             ORDER BY e.internal_date DESC, e.uid DESC
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![account_id, mailbox, sql_limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let items = rows
            .into_iter()
            .filter_map(|(entry_id, server_name, uidvalidity, uid)| {
                Some((
                    entry_id,
                    RemoteEntryRef {
                        mailbox: server_name,
                        uidvalidity: u64::try_from(uidvalidity).ok()?,
                        uid: u64::try_from(uid).ok()?,
                    },
                ))
            })
            .collect();
        Ok((items, missing_before.max(0) as usize))
    }

    /// Returns newest-first active entries whose cached `subject` or `sender`
    /// contains U+FFFD replacement characters from legacy non-UTF-8 headers.
    pub fn repair_header_candidates(
        &self,
        account_id: &str,
        mailbox: &str,
        limit: Option<usize>,
    ) -> Result<(Vec<(String, RemoteEntryRef)>, usize)> {
        let missing_before: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2 AND e.active = 1
               AND (instr(e.subject, char(65533)) > 0 OR instr(e.sender, char(65533)) > 0)",
            params![account_id, mailbox],
            |row| row.get(0),
        )?;
        let sql_limit = limit.map_or(i64::MAX, |n| n as i64);
        let mut stmt = self.connection.prepare(
            "SELECT e.id, m.server_name, e.uidvalidity, e.uid
             FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2 AND e.active = 1
               AND (instr(e.subject, char(65533)) > 0 OR instr(e.sender, char(65533)) > 0)
             ORDER BY e.internal_date DESC, e.uid DESC
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![account_id, mailbox, sql_limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let items = rows
            .into_iter()
            .filter_map(|(entry_id, server_name, uidvalidity, uid)| {
                Some((
                    entry_id,
                    RemoteEntryRef {
                        mailbox: server_name,
                        uidvalidity: u64::try_from(uidvalidity).ok()?,
                        uid: u64::try_from(uid).ok()?,
                    },
                ))
            })
            .collect();
        Ok((items, missing_before.max(0) as usize))
    }

    /// Replaces `subject` / `sender` after header decoding repair; triggers FTS5 upkeep.
    pub fn update_subject_sender(
        &mut self,
        entry_id: &str,
        subject: Option<&str>,
        sender: Option<&str>,
    ) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE mailbox_entries
             SET subject = COALESCE(?2, subject),
                 sender = COALESCE(?3, sender)
             WHERE id = ?1 AND active = 1",
            params![entry_id, subject, sender],
        )?;
        Ok(changed > 0)
    }

    pub fn sync_snapshot(&mut self, snapshot: &FixtureSnapshot) -> Result<SyncReport> {
        let mut seen = HashSet::new();
        for entry in &snapshot.entries {
            if !seen.insert(entry.uid) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "duplicate UID in snapshot",
                )
                .into());
            }
        }
        let (scan, mut report) = self.begin_scan(
            &snapshot.account_id,
            &snapshot.mailbox,
            snapshot.uidvalidity,
            snapshot.uidnext,
            snapshot.highest_modseq,
        )?;
        let page = self.apply_scan_page(&scan, &snapshot.entries)?;
        report.inserted += page.inserted;
        report.updated += page.updated;
        if snapshot.complete {
            report.deactivated += self.finish_scan(&scan)?;
        }
        Ok(report)
    }

    pub fn begin_scan(
        &mut self,
        account_id: &str,
        mailbox: &str,
        uidvalidity: u64,
        uidnext: u64,
        highest_modseq: Option<u64>,
    ) -> Result<(ScanToken, SyncReport)> {
        if account_id.is_empty() || mailbox.is_empty() || uidvalidity == 0 {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "invalid mailbox identity").into(),
            );
        }
        let validity = i64::try_from(uidvalidity)?;
        let next = i64::try_from(uidnext)?;
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT INTO accounts(id) VALUES (?1) ON CONFLICT(id) DO NOTHING",
            [account_id],
        )?;
        let existing: Option<(String, i64, i64)> = tx
            .query_row(
                "SELECT id, uidvalidity, sync_generation FROM mailboxes
             WHERE account_id = ?1 AND server_name = ?2",
                params![account_id, mailbox],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (mailbox_id, previous_validity, previous_generation) = match existing {
            Some(value) => value,
            None => {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO mailboxes(id, account_id, server_name, uidvalidity, uidnext)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, account_id, mailbox, validity, next],
                )?;
                (id, validity, 0)
            }
        };
        let generation = previous_generation.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "scan generation overflow")
        })?;
        let reset = previous_validity != validity;
        let mut deactivated = 0;
        if reset {
            tx.execute(
                "UPDATE mailboxes SET history_cursor_uid = 1 WHERE id = ?1",
                [&mailbox_id],
            )?;
            let old_ids: Vec<String> = {
                let mut statement = tx.prepare(
                    "SELECT id FROM mailbox_entries WHERE mailbox_id = ?1 AND active = 1",
                )?;
                statement
                    .query_map([&mailbox_id], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for id in old_ids {
                tx.execute("UPDATE mailbox_entries SET active = 0 WHERE id = ?1", [&id])?;
                tx.execute(
                    "INSERT INTO change_log(kind, entity_id) VALUES ('entry_removed', ?1)",
                    [&id],
                )?;
                deactivated += 1;
            }
            tx.execute(
                "INSERT INTO change_log(kind, entity_id) VALUES ('mailbox_reset', ?1)",
                [&mailbox_id],
            )?;
        }
        tx.execute(
            "UPDATE mailboxes SET uidvalidity = ?2, uidnext = ?3, highest_modseq = ?4,
             sync_generation = ?5, scan_in_progress = 1 WHERE id = ?1",
            params![
                mailbox_id,
                validity,
                next,
                highest_modseq.map(|value| value.to_string()),
                generation
            ],
        )?;
        tx.commit()?;
        Ok((
            ScanToken {
                mailbox_id: mailbox_id.clone(),
                uidvalidity: validity,
                generation,
            },
            SyncReport {
                mailbox_id,
                inserted: 0,
                updated: 0,
                deactivated,
                uidvalidity_reset: reset,
            },
        ))
    }

    pub fn mailbox_sync_state(
        &self,
        account_id: &str,
        mailbox: &str,
    ) -> Result<Option<MailboxSyncState>> {
        let row: Option<(String, i64, i64)> = self.connection.query_row(
            "SELECT id, uidvalidity, history_cursor_uid FROM mailboxes WHERE account_id = ?1 AND server_name = ?2",
            params![account_id, mailbox],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        row.map(|(mailbox_id, validity, cursor)| {
            Ok(MailboxSyncState {
                mailbox_id,
                uidvalidity: u64::try_from(validity)?,
                history_cursor_uid: u32::try_from(cursor)?,
            })
        })
        .transpose()
    }

    pub fn apply_scan_page(
        &mut self,
        scan: &ScanToken,
        entries: &[FixtureEntry],
    ) -> Result<SyncReport> {
        let mut seen = HashSet::new();
        for entry in entries {
            if !seen.insert(entry.uid) {
                return Err(
                    io::Error::new(io::ErrorKind::InvalidInput, "duplicate UID in page").into(),
                );
            }
            i64::try_from(entry.uid)?;
        }
        let tx = self.connection.transaction()?;
        ensure_scan_current(&tx, scan)?;
        let mut report = SyncReport {
            mailbox_id: scan.mailbox_id.clone(),
            inserted: 0,
            updated: 0,
            deactivated: 0,
            uidvalidity_reset: false,
        };
        for entry in entries {
            let uid = i64::try_from(entry.uid)?;
            let mut flags = entry.flags.clone();
            flags.retain(|flag| !flag.eq_ignore_ascii_case("\\Recent"));
            flags.sort();
            flags.dedup();
            let flags_json = serde_json::to_string(&flags)?;
            let existing: Option<ExistingEntry> = tx
                .query_row(
                    "SELECT id, internal_date, sender, subject, rfc_message_id, in_reply_to, references_json, flags, body, active
                 FROM mailbox_entries WHERE mailbox_id = ?1 AND uidvalidity = ?2 AND uid = ?3",
                    params![scan.mailbox_id, scan.uidvalidity, uid],
                    |row| {
                        Ok(ExistingEntry {
                            id: row.get(0)?,
                            internal_date: row.get(1)?,
                            sender: row.get(2)?,
                            subject: row.get(3)?,
                            rfc_message_id: row.get(4)?,
                            in_reply_to: row.get(5)?,
                            references_json: row.get(6)?,
                            flags: row.get(7)?,
                            body: row.get(8)?,
                            active: row.get::<_, i64>(9)? != 0,
                        })
                    },
                )
                .optional()?;
            if let Some(old) = existing {
                let body = entry.body.as_ref().or(old.body.as_ref());
                let in_reply_to = entry.in_reply_to.as_ref().or(old.in_reply_to.as_ref());
                let references_json = entry
                    .references_json
                    .as_ref()
                    .or(old.references_json.as_ref());
                let changed = !old.active
                    || old.internal_date != entry.internal_date
                    || old.sender != entry.sender
                    || old.subject != entry.subject
                    || old.rfc_message_id != entry.rfc_message_id
                    || in_reply_to != old.in_reply_to.as_ref()
                    || references_json != old.references_json.as_ref()
                    || old.flags != flags_json
                    || body != old.body.as_ref();
                if changed {
                    tx.execute(
                        "UPDATE mailbox_entries SET internal_date = ?2, sender = ?3, subject = ?4,
                         rfc_message_id = ?5, in_reply_to = ?6, references_json = ?7,
                         flags = ?8, body = ?9, active = 1, seen_generation = ?10
                         WHERE id = ?1",
                        params![
                            old.id,
                            entry.internal_date,
                            entry.sender,
                            entry.subject,
                            entry.rfc_message_id,
                            in_reply_to,
                            references_json,
                            flags_json,
                            body,
                            scan.generation
                        ],
                    )?;
                    report.updated += 1;
                    tx.execute(
                        "INSERT INTO change_log(kind, entity_id) VALUES ('entry_updated', ?1)",
                        [&old.id],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE mailbox_entries SET seen_generation = ?2 WHERE id = ?1",
                        params![old.id, scan.generation],
                    )?;
                }
            } else {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO mailbox_entries(id, mailbox_id, uidvalidity, uid, internal_date,
                     sender, subject, rfc_message_id, in_reply_to, references_json, flags, body, seen_generation)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        id,
                        scan.mailbox_id,
                        scan.uidvalidity,
                        uid,
                        entry.internal_date,
                        entry.sender,
                        entry.subject,
                        entry.rfc_message_id,
                        entry.in_reply_to,
                        entry.references_json,
                        flags_json,
                        entry.body,
                        scan.generation
                    ],
                )?;
                report.inserted += 1;
                tx.execute(
                    "INSERT INTO change_log(kind, entity_id) VALUES ('entry_added', ?1)",
                    [&id],
                )?;
            }
        }
        tx.commit()?;
        Ok(report)
    }

    /// Returns sorted UIDs already stored for this scan epoch inside `[first_uid, last_uid]`.
    pub fn known_uids(&self, scan: &ScanToken, first_uid: u32, last_uid: u32) -> Result<Vec<u32>> {
        if first_uid == 0 || last_uid < first_uid {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid UID interval").into());
        }
        let mut statement = self.connection.prepare(
            "SELECT uid FROM mailbox_entries
             WHERE mailbox_id = ?1 AND uidvalidity = ?2 AND uid BETWEEN ?3 AND ?4
             ORDER BY uid ASC",
        )?;
        let rows = statement
            .query_map(
                params![scan.mailbox_id, scan.uidvalidity, first_uid, last_uid],
                |row| row.get::<_, i64>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|uid| u32::try_from(uid).map_err(Into::into))
            .collect()
    }

    /// Updates only flags/active/seen_generation for existing UIDs without altering metadata.
    pub fn apply_scan_flags_page(
        &mut self,
        scan: &ScanToken,
        updates: &[(u32, Vec<String>)],
    ) -> Result<SyncReport> {
        let mut seen = HashSet::new();
        for (uid, _) in updates {
            if !seen.insert(*uid) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "duplicate UID in flags page",
                )
                .into());
            }
        }
        let tx = self.connection.transaction()?;
        ensure_scan_current(&tx, scan)?;
        let mut report = SyncReport {
            mailbox_id: scan.mailbox_id.clone(),
            inserted: 0,
            updated: 0,
            deactivated: 0,
            uidvalidity_reset: false,
        };
        for (uid, raw_flags) in updates {
            let uid_i64 = i64::from(*uid);
            let mut flags = raw_flags.clone();
            flags.retain(|flag| !flag.eq_ignore_ascii_case("\\Recent"));
            flags.sort();
            flags.dedup();
            let flags_json = serde_json::to_string(&flags)?;
            let existing: Option<(String, String, bool)> = tx
                .query_row(
                    "SELECT id, flags, active FROM mailbox_entries
                     WHERE mailbox_id = ?1 AND uidvalidity = ?2 AND uid = ?3",
                    params![scan.mailbox_id, scan.uidvalidity, uid_i64],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? != 0)),
                )
                .optional()?;
            let Some((id, old_flags, active)) = existing else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "flag update targeted unknown UID",
                )
                .into());
            };
            if !active || old_flags != flags_json {
                tx.execute(
                    "UPDATE mailbox_entries
                     SET flags = ?2, active = 1, seen_generation = ?3
                     WHERE id = ?1",
                    params![id, flags_json, scan.generation],
                )?;
                report.updated += 1;
                tx.execute(
                    "INSERT INTO change_log(kind, entity_id) VALUES ('entry_updated', ?1)",
                    [&id],
                )?;
            } else {
                tx.execute(
                    "UPDATE mailbox_entries SET seen_generation = ?2 WHERE id = ?1",
                    params![id, scan.generation],
                )?;
            }
        }
        tx.commit()?;
        Ok(report)
    }

    pub fn finish_scan(&mut self, scan: &ScanToken) -> Result<usize> {
        let tx = self.connection.transaction()?;
        ensure_scan_current(&tx, scan)?;
        let missing_ids: Vec<String> = {
            let mut statement = tx.prepare(
                "SELECT id FROM mailbox_entries WHERE mailbox_id = ?1 AND uidvalidity = ?2
                 AND active = 1 AND seen_generation <> ?3",
            )?;
            statement
                .query_map(
                    params![scan.mailbox_id, scan.uidvalidity, scan.generation],
                    |row| row.get(0),
                )?
                .collect::<rusqlite::Result<_>>()?
        };
        for id in &missing_ids {
            tx.execute("UPDATE mailbox_entries SET active = 0 WHERE id = ?1", [id])?;
            tx.execute(
                "INSERT INTO change_log(kind, entity_id) VALUES ('entry_removed', ?1)",
                [id],
            )?;
        }
        tx.execute(
            "UPDATE mailboxes SET scan_in_progress = 0 WHERE id = ?1",
            [&scan.mailbox_id],
        )?;
        tx.commit()?;
        Ok(missing_ids.len())
    }

    /// Completes one observed UID interval. Only entries inside this interval
    /// can be marked missing; the historical cursor advances in the same commit.
    pub fn finish_scan_range(
        &mut self,
        scan: &ScanToken,
        first_uid: u32,
        last_uid: u32,
        next_history_cursor: Option<u32>,
    ) -> Result<usize> {
        if first_uid == 0 || last_uid < first_uid || next_history_cursor == Some(0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid UID interval").into());
        }
        let tx = self.connection.transaction()?;
        ensure_scan_current(&tx, scan)?;
        let missing_ids: Vec<String> = {
            let mut statement = tx.prepare(
                "SELECT id FROM mailbox_entries WHERE mailbox_id = ?1 AND uidvalidity = ?2
                 AND active = 1 AND uid BETWEEN ?3 AND ?4 AND seen_generation <> ?5",
            )?;
            statement
                .query_map(
                    params![
                        scan.mailbox_id,
                        scan.uidvalidity,
                        first_uid,
                        last_uid,
                        scan.generation
                    ],
                    |row| row.get(0),
                )?
                .collect::<rusqlite::Result<_>>()?
        };
        for id in &missing_ids {
            tx.execute("UPDATE mailbox_entries SET active = 0 WHERE id = ?1", [id])?;
            tx.execute(
                "INSERT INTO change_log(kind, entity_id) VALUES ('entry_removed', ?1)",
                [id],
            )?;
        }
        if let Some(cursor) = next_history_cursor {
            tx.execute(
                "UPDATE mailboxes SET scan_in_progress = 0, history_cursor_uid = ?2 WHERE id = ?1",
                params![scan.mailbox_id, cursor],
            )?;
        } else {
            tx.execute(
                "UPDATE mailboxes SET scan_in_progress = 0 WHERE id = ?1",
                [&scan.mailbox_id],
            )?;
        }
        tx.commit()?;
        Ok(missing_ids.len())
    }

    pub fn list_messages(&self, cursor: Option<&str>, limit: usize) -> Result<MessagePage> {
        self.list_messages_scoped(cursor, limit, None, None)
    }

    pub fn list_messages_scoped(
        &self,
        cursor: Option<&str>,
        limit: usize,
        account_id: Option<&str>,
        mailbox: Option<&str>,
    ) -> Result<MessagePage> {
        let decoded = match cursor {
            Some(value) => {
                let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| {
                    crate::error::CoreError::InvalidArgument("invalid cursor encoding".into())
                })?;
                let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| {
                    crate::error::CoreError::InvalidArgument("invalid cursor structure".into())
                })?;
                if cursor.version != 1 {
                    return Err(
                        io::Error::new(io::ErrorKind::InvalidInput, "unsupported cursor").into(),
                    );
                }
                Some(cursor)
            }
            None => None,
        };
        let limit = limit.clamp(1, 100);
        let mut statement = self.connection.prepare(
            "SELECT e.id, e.mailbox_id, e.uid, e.internal_date, e.sender, e.subject, e.flags, e.body IS NOT NULL,
                    (SELECT desired_state FROM operation_outbox o WHERE o.entry_id = e.id
                     AND o.status IN ('pending', 'in_flight', 'outcome_unknown') ORDER BY o.queue_sequence DESC LIMIT 1)
             FROM mailbox_entries e
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE e.active = 1
             AND (?1 IS NULL OR e.internal_date < ?1 OR (e.internal_date = ?1 AND e.id < ?2))
             AND (?3 IS NULL OR m.account_id = ?3)
             AND (?4 IS NULL OR m.server_name = ?4)
             ORDER BY e.internal_date DESC, e.id DESC LIMIT ?5",
        )?;
        let date = decoded.as_ref().map(|value| value.internal_date);
        let id = decoded.as_ref().map(|value| value.id.as_str());
        let mut items: Vec<MessageSummary> = statement
            .query_map(
                params![date, id, account_id, mailbox, (limit + 1) as i64],
                summary_from_row,
            )?
            .collect::<rusqlite::Result<_>>()?;
        let has_more = items.len() > limit;
        items.truncate(limit);
        let next_cursor = if has_more {
            items.last().map(|last| {
                URL_SAFE_NO_PAD.encode(
                    serde_json::to_vec(&Cursor {
                        version: 1,
                        internal_date: last.internal_date,
                        id: last.id.clone(),
                    })
                    .expect("cursor serialization"),
                )
            })
        } else {
            None
        };
        Ok(MessagePage { items, next_cursor })
    }

    /// Returns cached raw MIME bytes for an entry from `entry_sources`/`mime_sources`,
    /// or `None` if no raw source is cached locally.
    pub fn get_raw_mime(&self, entry_id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .connection
            .query_row(
                "SELECT s.raw_mime FROM entry_sources e
                 JOIN mime_sources s ON s.id = e.source_id
                 WHERE e.entry_id = ?1",
                [entry_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn list_local_mailboxes(&self) -> Result<serde_json::Value> {
        let mut statement = self.connection.prepare(
            r#"WITH active_outbox AS (
                SELECT entry_id, desired_state
                FROM (
                    SELECT entry_id, desired_state,
                           ROW_NUMBER() OVER (PARTITION BY entry_id ORDER BY queue_sequence DESC) AS rn
                    FROM operation_outbox
                    WHERE status IN ('pending', 'in_flight', 'outcome_unknown')
                )
                WHERE rn = 1
            )
            SELECT m.account_id, m.server_name, m.id,
                   coalesce(sum(CASE WHEN e.active = 1 THEN 1 ELSE 0 END), 0),
                   coalesce(sum(CASE WHEN e.active = 1 AND coalesce(
                       ao.desired_state = 'seen',
                       instr(lower(e.flags), '"\\seen"') > 0
                   ) = 0 THEN 1 ELSE 0 END), 0),
                   s.last_success_at,
                   coalesce(s.phase, 'idle')
            FROM mailboxes m
            LEFT JOIN mailbox_entries e ON e.mailbox_id = m.id
            LEFT JOIN active_outbox ao ON ao.entry_id = e.id
            LEFT JOIN sync_status s ON s.account_id = m.account_id AND s.mailbox = m.server_name
            GROUP BY m.id, m.account_id, m.server_name, s.last_success_at, s.phase
            ORDER BY m.account_id ASC, m.server_name ASC"#,
        )?;
        let items: Vec<serde_json::Value> = statement
            .query_map([], |row| {
                Ok(serde_json::json!({
                    "account_id": row.get::<_, String>(0)?,
                    "mailbox": row.get::<_, String>(1)?,
                    "mailbox_id": row.get::<_, String>(2)?,
                    "message_count": row.get::<_, i64>(3)?,
                    "unread_count": row.get::<_, i64>(4)?,
                    "last_success_at": row.get::<_, Option<i64>>(5)?,
                    "sync_phase": row.get::<_, String>(6)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(serde_json::json!({ "items": items }))
    }

    /// Rebuilds all derived scores from server facts and user events. No network is involved.
    pub fn get_message(&self, id: &str) -> Result<Option<MessageDetail>> {
        self.get_message_chunk(id, 0, 4000, None)
    }

    pub fn get_message_chunk(
        &self,
        id: &str,
        offset: usize,
        max_chars: usize,
        if_version: Option<i64>,
    ) -> Result<Option<MessageDetail>> {
        use crate::error::CoreError;
        if !(1..=32000).contains(&max_chars) || offset > i32::MAX as usize {
            return Err(CoreError::InvalidArgument(
                "max_chars must be 1..32000 and offset must be 0..2147483647".into(),
            )
            .into());
        }
        let mut statement = self.connection.prepare(
            "SELECT id, mailbox_id, uid, internal_date, sender, subject, flags, body IS NOT NULL,
                    (SELECT desired_state FROM operation_outbox o WHERE o.entry_id = mailbox_entries.id
                     AND o.status IN ('pending', 'in_flight', 'outcome_unknown') ORDER BY o.queue_sequence DESC LIMIT 1),
                    rfc_message_id, substr(body, ?2+1, ?3), length(body),
                    (SELECT revision FROM content_versions v WHERE v.entry_id=mailbox_entries.id)
             FROM mailbox_entries WHERE id = ?1 AND active = 1",
        )?;
        let message = statement
            .query_row(params![id, offset as i64, max_chars as i64], |row| {
                let body: Option<String> = row.get(10)?;
                let total_chars = row.get::<_, Option<i64>>(11)?.map(|n| n as usize);
                let end_offset = offset + body.as_ref().map_or(0, |text| text.chars().count());
                Ok(MessageDetail {
                    summary: summary_from_row(row)?,
                    rfc_message_id: row.get(9)?,
                    body,
                    body_page: BodyPage {
                        version: row.get(12)?,
                        total_chars,
                        offset,
                        end_offset,
                        truncated: total_chars.is_some_and(|n| end_offset < n),
                        next_offset: total_chars.filter(|n| end_offset < *n).map(|_| end_offset),
                    },
                    source_trust: "untrusted",
                })
            })
            .optional()?;
        if let Some(message) = &message {
            if if_version.is_some_and(|expected| expected != message.body_page.version) {
                return Err(CoreError::ContentChanged.into());
            }
            if message.body_page.total_chars.is_some_and(|n| offset > n) {
                return Err(
                    CoreError::InvalidArgument("offset exceeds cached body length".into()).into(),
                );
            }
        }
        Ok(message)
    }

    pub fn queue_set_seen(
        &mut self,
        command_id: &str,
        entry_id: &str,
        desired_seen: bool,
        created_at: i64,
    ) -> Result<SetSeenOperation> {
        if command_id.is_empty() || command_id.len() > 128 {
            return Err(
                crate::error::CoreError::InvalidArgument("invalid command_id".into()).into(),
            );
        }
        let tx = self.connection.transaction()?;
        let existing: Option<(String, String, String, String)> = tx.query_row(
            "SELECT id, entry_id, desired_state, status FROM operation_outbox WHERE command_id = ?1",
            [command_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).optional()?;
        if let Some((id, target, desired, status)) = existing {
            if target != entry_id || desired != if desired_seen { "seen" } else { "unseen" } {
                return Err(crate::error::CoreError::IdempotencyConflict.into());
            }
            return Ok(SetSeenOperation {
                id,
                command_id: command_id.to_owned(),
                entry_id: entry_id.to_owned(),
                desired_seen,
                status,
            });
        }
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM mailbox_entries e JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE e.id = ?1 AND e.active = 1 AND e.uidvalidity = m.uidvalidity)",
            [entry_id],
            |row| row.get(0),
        )?;
        if !valid {
            return Err(crate::error::CoreError::EntryStale.into());
        }
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO operation_outbox(id, command_id, entry_id, desired_state, status, created_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5)",
            params![id, command_id, entry_id, if desired_seen {"seen"} else {"unseen"}, created_at],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('operation_queued', ?1)",
            [&id],
        )?;
        tx.commit()?;
        Ok(SetSeenOperation {
            id,
            command_id: command_id.to_owned(),
            entry_id: entry_id.to_owned(),
            desired_seen,
            status: "pending".into(),
        })
    }

    pub fn get_operation(&self, command_id: &str) -> Result<Option<SetSeenOperation>> {
        Ok(self
            .connection
            .query_row(
                "SELECT id, command_id, entry_id, desired_state, status FROM operation_outbox
             WHERE command_id = ?1",
                [command_id],
                |row| {
                    Ok(SetSeenOperation {
                        id: row.get(0)?,
                        command_id: row.get(1)?,
                        entry_id: row.get(2)?,
                        desired_seen: row.get::<_, String>(3)? == "seen",
                        status: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn get_entry_operation(&self, entry_id: &str) -> Result<Option<SetSeenOperation>> {
        Ok(self
            .connection
            .query_row(
                "SELECT id, command_id, entry_id, desired_state, status FROM operation_outbox
             WHERE entry_id = ?1 ORDER BY queue_sequence DESC LIMIT 1",
                [entry_id],
                |row| {
                    Ok(SetSeenOperation {
                        id: row.get(0)?,
                        command_id: row.get(1)?,
                        entry_id: row.get(2)?,
                        desired_seen: row.get::<_, String>(3)? == "seen",
                        status: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn next_set_seen(
        &self,
        account_id: &str,
        mailbox: &str,
    ) -> Result<Option<SetSeenOperation>> {
        Ok(self
            .connection
            .query_row(
                "SELECT o.id, o.command_id, o.entry_id, o.desired_state, o.status
             FROM operation_outbox o
             JOIN mailbox_entries e ON e.id = o.entry_id
             JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE m.account_id = ?1 AND m.server_name = ?2
               AND o.status IN ('pending', 'outcome_unknown')
             ORDER BY o.queue_sequence LIMIT 1",
                params![account_id, mailbox],
                |row| {
                    Ok(SetSeenOperation {
                        id: row.get(0)?,
                        command_id: row.get(1)?,
                        entry_id: row.get(2)?,
                        desired_seen: row.get::<_, String>(3)? == "seen",
                        status: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Persist the uncertainty boundary immediately before issuing UID STORE.
    pub fn begin_set_seen_store(&mut self, operation: &SetSeenOperation) -> Result<()> {
        let tx = self.connection.transaction()?;
        let changed = tx.execute(
            "UPDATE operation_outbox SET status = 'in_flight' WHERE id = ?1 AND status = 'pending'",
            [&operation.id],
        )?;
        if changed != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "operation is no longer pending",
            )
            .into());
        }
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('operation_updated', ?1)",
            [&operation.id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_set_seen(
        &mut self,
        operation: &SetSeenOperation,
        status: &str,
        reference: Option<&RemoteEntryRef>,
        remote_flags: Option<&[String]>,
    ) -> Result<()> {
        if !matches!(status, "remote_confirmed" | "outcome_unknown" | "conflict") {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "invalid operation status").into(),
            );
        }
        if status == "remote_confirmed" && (remote_flags.is_none() || reference.is_none()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "confirmed operation needs remote identity and flags",
            )
            .into());
        }
        let tx = self.connection.transaction()?;
        let changed = tx.execute(
            "UPDATE operation_outbox SET status = ?2 WHERE id = ?1
             AND status IN ('pending', 'in_flight', 'outcome_unknown')",
            params![operation.id, status],
        )?;
        if changed != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "operation was already resolved",
            )
            .into());
        }
        if let Some(flags) = remote_flags {
            let reference = reference.ok_or("remote flags without identity")?;
            let mut flags = flags.to_vec();
            flags.retain(|flag| !flag.eq_ignore_ascii_case("\\Recent"));
            flags.sort();
            flags.dedup();
            let updated = tx.execute(
                "UPDATE mailbox_entries SET flags = ?2 WHERE id = ?1 AND active = 1
                 AND uidvalidity = ?3 AND uid = ?4 AND mailbox_id IN
                 (SELECT id FROM mailboxes WHERE server_name = ?5 AND uidvalidity = ?3)",
                params![
                    operation.entry_id,
                    serde_json::to_string(&flags)?,
                    i64::try_from(reference.uidvalidity)?,
                    i64::try_from(reference.uid)?,
                    reference.mailbox
                ],
            )?;
            if updated != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "entry identity changed before confirmation",
                )
                .into());
            }
            tx.execute(
                "INSERT INTO change_log(kind, entity_id) VALUES ('entry_updated', ?1)",
                [&operation.entry_id],
            )?;
        }
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('operation_updated', ?1)",
            [&operation.id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<MessageSummary>> {
        if query.len() > 256 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "query too long").into());
        }
        let mut statement = self.connection.prepare(
            "SELECT e.id, e.mailbox_id, e.uid, e.internal_date, e.sender, e.subject, e.flags,
                    e.body IS NOT NULL,
                    (SELECT desired_state FROM operation_outbox o WHERE o.entry_id = e.id
                     AND o.status IN ('pending', 'in_flight', 'outcome_unknown') ORDER BY o.queue_sequence DESC LIMIT 1)
             FROM entries_fts JOIN mailbox_entries e ON e.rowid = entries_fts.rowid
             WHERE entries_fts MATCH ?1 AND e.active = 1
             ORDER BY e.internal_date DESC, e.id DESC LIMIT ?2",
        )?;
        Ok(statement
            .query_map(params![query, limit.clamp(1, 100) as i64], summary_from_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn changes_after(&self, sequence: i64, limit: usize) -> Result<Vec<Change>> {
        let mut statement = self.connection.prepare(
            "SELECT sequence, kind, entity_id FROM change_log WHERE sequence > ?1
             ORDER BY sequence ASC LIMIT ?2",
        )?;
        Ok(statement
            .query_map(params![sequence, limit.clamp(1, 1000) as i64], |row| {
                Ok(Change {
                    sequence: row.get(0)?,
                    kind: row.get(1)?,
                    entity_id: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Only exposure observations expire; durable opens/feedback and operations stay intact.
    pub fn prune_shown_events(
        &mut self,
        keep_days: u32,
        now_ms: i64,
        dry_run: bool,
    ) -> Result<serde_json::Value> {
        if !(1..=3650).contains(&keep_days) || now_ms < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "keep_days must be between 1 and 3650",
            )
            .into());
        }
        let cutoff = now_ms.saturating_sub(i64::from(keep_days) * 86_400_000);
        let tx = self.connection.transaction()?;
        let eligible: i64 = tx.query_row(
            "SELECT COUNT(*) FROM interaction_events WHERE kind = 'shown' AND occurred_at < ?1",
            [cutoff],
            |row| row.get(0),
        )?;
        let deleted = if dry_run {
            0
        } else {
            tx.execute(
                "DELETE FROM interaction_events WHERE kind = 'shown' AND occurred_at < ?1",
                [cutoff],
            )?
        };
        if deleted > 0 {
            tx.execute("INSERT INTO change_log(kind, entity_id) VALUES ('interaction_events_pruned', 'shown')", [])?;
        }
        tx.commit()?;
        Ok(
            serde_json::json!({"kind": "shown", "keep_days": keep_days, "before_ms": cutoff,
            "dry_run": dry_run, "eligible": eligible, "deleted": deleted}),
        )
    }

    /// Export a bounded, append-stable snapshot without joining message data.
    pub fn export_interactions(
        &self,
        after_sequence: i64,
        through_sequence: Option<i64>,
        limit: usize,
    ) -> Result<InteractionPage> {
        if after_sequence < 0
            || through_sequence.is_some_and(|v| v < 0)
            || !(1..=500).contains(&limit)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid event export cursor or limit",
            )
            .into());
        }
        let latest: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM interaction_events",
            [],
            |row| row.get(0),
        )?;
        let through = through_sequence.unwrap_or(latest).min(latest);
        let mut statement = self.connection.prepare(
            "SELECT sequence, occurred_at, entry_id, kind FROM interaction_events
             WHERE sequence > ?1 AND sequence <= ?2 ORDER BY sequence LIMIT ?3",
        )?;
        let mut items = statement
            .query_map(
                params![after_sequence, through, (limit + 1) as i64],
                |row| {
                    Ok(InteractionEvent {
                        format_version: 1,
                        sequence: row.get(0)?,
                        occurred_at: row.get(1)?,
                        entry_id: row.get(2)?,
                        kind: row.get(3)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = items.len() > limit;
        items.truncate(limit);
        let next_after_sequence = if more {
            items.last().map(|item| item.sequence)
        } else {
            None
        };
        Ok(InteractionPage {
            items,
            through_sequence: through,
            next_after_sequence,
        })
    }

    pub fn record_interaction(
        &mut self,
        entry_id: &str,
        kind: &str,
        occurred_at: i64,
    ) -> Result<i64> {
        if !matches!(kind, "shown" | "opened" | "priority_up" | "priority_down") {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "unsupported interaction").into(),
            );
        }
        let tx = self.connection.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM mailbox_entries WHERE id = ?1)",
            [entry_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(crate::error::CoreError::NotFound.into());
        }
        tx.execute(
            "INSERT INTO interaction_events(occurred_at, entry_id, kind) VALUES (?1, ?2, ?3)",
            params![occurred_at, entry_id, kind],
        )?;
        let sequence = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('interaction_recorded', ?1)",
            [entry_id],
        )?;
        tx.commit()?;
        Ok(sequence)
    }
}

fn ensure_scan_current(tx: &rusqlite::Transaction<'_>, scan: &ScanToken) -> Result<()> {
    let current: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM mailboxes WHERE id = ?1 AND uidvalidity = ?2
         AND sync_generation = ?3 AND scan_in_progress = 1)",
        params![scan.mailbox_id, scan.uidvalidity, scan.generation],
        |row| row.get(0),
    )?;
    if !current {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "scan token is no longer current",
        )
        .into());
    }
    Ok(())
}

fn submission_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SubmissionRecord> {
    Ok(SubmissionRecord {
        id: row.get(0)?,
        command_id: row.get(1)?,
        account_id: row.get(2)?,
        message_id: row.get(3)?,
        mime_sha256: row.get(4)?,
        status: row.get(5)?,
        sent_copy_status: row.get(6)?,
        response_code: row.get(7)?,
    })
}

fn summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageSummary> {
    let flags_json: String = row.get(6)?;
    let mut flags: Vec<String> = serde_json::from_str(&flags_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let desired: Option<String> = row.get(8)?;
    if let Some(desired) = desired {
        flags.retain(|flag| !flag.eq_ignore_ascii_case("\\Seen"));
        if desired == "seen" {
            flags.push("\\Seen".to_owned());
        }
    }
    let uid: i64 = row.get(2)?;
    Ok(MessageSummary {
        id: row.get(0)?,
        mailbox_id: row.get(1)?,
        uid: uid as u64,
        internal_date: row.get(3)?,
        sender: row.get(4)?,
        subject: row.get(5)?,
        flags,
        body_cached: row.get(7)?,
    })
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
