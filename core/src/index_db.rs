//! Disposable, rebuildable derived-index database (`<profile>/index.db`).
//!
//! Keeps extracted text documents, chunks, and FTS5 tables separate from the
//! authoritative `heed.db` fact database so backups stay compact and corrupted
//! or outdated indexes can be discarded and rebuilt from raw sources.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, params};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const INDEX_SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexChunkInput {
    pub id: String,
    pub ordinal: i64,
    pub start_char: i64,
    pub end_char: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexSearchHit {
    pub chunk_id: String,
    pub document_id: String,
    pub source_id: String,
    pub start_char: i64,
    pub end_char: i64,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexStats {
    pub documents: i64,
    pub chunks: i64,
}

pub struct IndexDatabase {
    connection: Connection,
}

impl IndexDatabase {
    pub fn index_path(profile_dir: &Path) -> PathBuf {
        profile_dir.join("index.db")
    }

    pub fn open(profile_dir: &Path) -> Result<Self> {
        fs::create_dir_all(profile_dir)?;
        let connection = Connection::open(Self::index_path(profile_dir))?;
        Self::init(connection)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    /// Discards an existing `index.db` (plus WAL/SHM sidecars) and creates a fresh empty index.
    pub fn reset(profile_dir: &Path) -> Result<Self> {
        let base = Self::index_path(profile_dir);
        for candidate in [
            base.clone(),
            PathBuf::from(format!("{}-wal", base.display())),
            PathBuf::from(format!("{}-shm", base.display())),
        ] {
            match fs::remove_file(candidate) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Self::open(profile_dir)
    }

    fn init(connection: Connection) -> Result<Self> {
        connection.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > INDEX_SCHEMA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "index database schema is newer than this core",
            )
            .into());
        }
        connection.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        if version < 1 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS documents (
                    id TEXT PRIMARY KEY,
                    source_id TEXT NOT NULL,
                    parser_version INTEGER NOT NULL,
                    part_key TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    text TEXT NOT NULL,
                    total_chars INTEGER NOT NULL,
                    truncated INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS documents_by_source
                    ON documents (source_id, parser_version);
                CREATE TABLE IF NOT EXISTS content_chunks (
                    id TEXT PRIMARY KEY,
                    document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                    ordinal INTEGER NOT NULL,
                    start_char INTEGER NOT NULL,
                    end_char INTEGER NOT NULL,
                    text TEXT NOT NULL,
                    UNIQUE(document_id, ordinal)
                );
                CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts
                    USING fts5(text, content='content_chunks', content_rowid='rowid');
                CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON content_chunks BEGIN
                    INSERT INTO chunks_fts(rowid, text) VALUES (new.rowid, new.text);
                END;
                CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON content_chunks BEGIN
                    INSERT INTO chunks_fts(chunks_fts, rowid, text)
                    VALUES ('delete', old.rowid, old.text);
                END;
                CREATE TRIGGER IF NOT EXISTS chunks_au AFTER UPDATE OF text ON content_chunks BEGIN
                    INSERT INTO chunks_fts(chunks_fts, rowid, text)
                    VALUES ('delete', old.rowid, old.text);
                    INSERT INTO chunks_fts(rowid, text) VALUES (new.rowid, new.text);
                END;
                PRAGMA user_version = 1;
                COMMIT;",
            )?;
        }
        Ok(Self { connection })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_document(
        &mut self,
        document_id: &str,
        source_id: &str,
        parser_version: i64,
        part_key: &str,
        kind: &str,
        text: &str,
        total_chars: i64,
        truncated: bool,
        chunks: &[IndexChunkInput],
    ) -> Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute("DELETE FROM documents WHERE id = ?1", [document_id])?;
        tx.execute(
            "INSERT INTO documents (
                id, source_id, parser_version, part_key, kind, text, total_chars, truncated
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                document_id,
                source_id,
                parser_version,
                part_key,
                kind,
                text,
                total_chars,
                i64::from(truncated),
            ],
        )?;
        for chunk in chunks {
            tx.execute(
                "INSERT INTO content_chunks (
                    id, document_id, ordinal, start_char, end_char, text
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    chunk.id,
                    document_id,
                    chunk.ordinal,
                    chunk.start_char,
                    chunk.end_char,
                    chunk.text,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<IndexSearchHit>> {
        let mut stmt = self.connection.prepare(
            "SELECT c.id, c.document_id, d.source_id, c.start_char, c.end_char, c.text
             FROM chunks_fts f
             JOIN content_chunks c ON c.rowid = f.rowid
             JOIN documents d ON d.id = c.document_id
             WHERE chunks_fts MATCH ?1
             ORDER BY bm25(chunks_fts), c.document_id, c.ordinal
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![query, limit as i64], |row| {
            Ok(IndexSearchHit {
                chunk_id: row.get(0)?,
                document_id: row.get(1)?,
                source_id: row.get(2)?,
                start_char: row.get(3)?,
                end_char: row.get(4)?,
                text: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn stats(&self) -> Result<IndexStats> {
        let documents: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM documents", [], |r| r.get(0))?;
        let chunks: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM content_chunks", [], |r| r.get(0))?;
        Ok(IndexStats { documents, chunks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn indexes_replaces_and_searches_chunks_with_fts5() {
        let mut index = IndexDatabase::in_memory().unwrap();
        index
            .upsert_document(
                "doc-1",
                "src-1",
                3,
                "1",
                "body",
                "Project handover notes",
                22,
                false,
                &[IndexChunkInput {
                    id: "c-1".into(),
                    ordinal: 0,
                    start_char: 0,
                    end_char: 22,
                    text: "Project handover notes".into(),
                }],
            )
            .unwrap();
        assert_eq!(
            index.stats().unwrap(),
            IndexStats {
                documents: 1,
                chunks: 1
            }
        );
        let hits = index.search_fts("handover", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source_id, "src-1");

        // Replacing removes old FTS entries cleanly via cascade triggers.
        index
            .upsert_document(
                "doc-1",
                "src-1",
                3,
                "1",
                "body",
                "Quarterly budget review",
                23,
                false,
                &[IndexChunkInput {
                    id: "c-2".into(),
                    ordinal: 0,
                    start_char: 0,
                    end_char: 23,
                    text: "Quarterly budget review".into(),
                }],
            )
            .unwrap();
        assert!(index.search_fts("handover", 10).unwrap().is_empty());
        assert_eq!(index.search_fts("budget", 10).unwrap().len(), 1);
    }

    #[test]
    fn reset_discards_derived_index_cleanly() {
        let dir = std::env::temp_dir().join(format!("heed-index-{}", Uuid::new_v4()));
        let mut index = IndexDatabase::open(&dir).unwrap();
        index
            .upsert_document(
                "doc-1",
                "src-1",
                3,
                "1",
                "body",
                "Disposable derived text",
                23,
                false,
                &[IndexChunkInput {
                    id: "c-1".into(),
                    ordinal: 0,
                    start_char: 0,
                    end_char: 23,
                    text: "Disposable derived text".into(),
                }],
            )
            .unwrap();
        drop(index);

        let rebuilt = IndexDatabase::reset(&dir).unwrap();
        assert_eq!(
            rebuilt.stats().unwrap(),
            IndexStats {
                documents: 0,
                chunks: 0
            }
        );
        drop(rebuilt);
        fs::remove_dir_all(dir).unwrap();
    }
}
