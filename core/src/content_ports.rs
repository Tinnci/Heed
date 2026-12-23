//! Complete content transactions. Application services never receive DB callbacks.
use crate::db::{EmbeddingClaim, ParseClaim, VectorRow};
use crate::{
    application::{LocalSearchParams, Result},
    content::ParsedContent,
    content_search::ContentSearchStore,
    db::{Database, RemoteEntryRef},
    embedding::{Model, Segment},
};
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub trait ContentReadStore: ContentSearchStore {
    fn manifest(&self, entry: &str) -> Result<Value>;
    fn document(
        &self,
        entry: &str,
        id: &str,
        offset: usize,
        count: usize,
        version: Option<i64>,
    ) -> Result<Value>;
    fn attachment(
        &self,
        entry: &str,
        id: &str,
        offset: usize,
        count: usize,
        version: Option<i64>,
    ) -> Result<Value>;
    fn jobs(&self, limit: usize) -> Result<Vec<crate::db::IndexJob>>;
    fn semantic_status(&self) -> Result<Value>;
}
impl ContentReadStore for Database {
    fn manifest(&self, e: &str) -> Result<Value> {
        self.content_manifest(e)
    }
    fn document(&self, e: &str, id: &str, o: usize, n: usize, v: Option<i64>) -> Result<Value> {
        self.read_document(e, id, o, n, v)
    }
    fn attachment(&self, e: &str, id: &str, o: usize, n: usize, v: Option<i64>) -> Result<Value> {
        self.read_attachment(e, id, o, n, v)
    }
    fn jobs(&self, n: usize) -> Result<Vec<crate::db::IndexJob>> {
        self.index_jobs(n)
    }
    fn semantic_status(&self) -> Result<Value> {
        Database::semantic_status(self)
    }
}
pub trait DerivedStore {
    fn enqueue_embeddings(&self, at: i64) -> Result<()>;
    fn claim_parse(&self, at: i64) -> Result<Option<ParseClaim>>;
    fn claim_embedding(&self, at: i64) -> Result<Option<EmbeddingClaim>>;
    fn model(&self) -> Result<Option<Model>>;
    fn finish_parse(
        &self,
        c: &ParseClaim,
        p: std::result::Result<&ParsedContent, &str>,
        at: i64,
    ) -> Result<bool>;
    fn finish_embedding(
        &self,
        c: &EmbeddingClaim,
        p: std::result::Result<&[Segment], &str>,
        at: i64,
    ) -> Result<bool>;
    fn cache(&self, e: &str, a: &str, r: &RemoteEntryRef, raw: &[u8], at: i64) -> Result<bool>;
    fn publish(&self, e: &str, p: &ParsedContent, at: i64) -> Result<bool>;
    fn fail_parse(&self, s: &str, code: &str, at: i64) -> Result<()>;
}
pub struct SemanticSnapshot {
    pub profile: String,
    pub revision: Value,
    pub model: Model,
    pub coverage: Value,
    pub semantic: Value,
}
pub trait SemanticStore {
    fn configure(&self, model: &Model, at: i64) -> Result<Value>;
    fn snapshot(&self, p: &LocalSearchParams) -> Result<SemanticSnapshot>;
    fn vectors(
        &self,
        revision: &Value,
        model: &str,
        after: i64,
        entry: &str,
        p: &LocalSearchParams,
    ) -> Result<Vec<VectorRow>>;
    fn lexical(&self, revision: &Value, p: &LocalSearchParams) -> Result<Vec<(String, String)>>;
    fn hydrate(&self, revision: &Value, refs: &[(String, String)]) -> Result<Vec<Value>>;
}
pub struct SharedContentStore<'a>(pub &'a Arc<Mutex<Database>>);
/// Automatic admission checks share the database mutex with policy updates.
/// Once pause returns, no subsequent background claim can obtain a lease.
pub struct BackgroundContentStore<'a>(pub SharedContentStore<'a>);
impl DerivedStore for BackgroundContentStore<'_> {
    fn enqueue_embeddings(&self, t: i64) -> Result<()> {
        self.0.enqueue_embeddings(t)
    }
    fn claim_parse(&self, t: i64) -> Result<Option<ParseClaim>> {
        let mut db = self.0.lock()?;
        if db.background_indexing_paused()? {
            return Ok(None);
        }
        db.claim_index_job(t)
    }
    fn claim_embedding(&self, t: i64) -> Result<Option<EmbeddingClaim>> {
        let mut db = self.0.lock()?;
        if db.background_indexing_paused()? {
            return Ok(None);
        }
        db.claim_embedding_job(t)
    }
    fn model(&self) -> Result<Option<Model>> {
        self.0.model()
    }
    fn finish_parse(
        &self,
        c: &ParseClaim,
        p: std::result::Result<&ParsedContent, &str>,
        t: i64,
    ) -> Result<bool> {
        self.0.finish_parse(c, p, t)
    }
    fn finish_embedding(
        &self,
        c: &EmbeddingClaim,
        p: std::result::Result<&[Segment], &str>,
        t: i64,
    ) -> Result<bool> {
        self.0.finish_embedding(c, p, t)
    }
    fn cache(&self, e: &str, a: &str, r: &RemoteEntryRef, raw: &[u8], t: i64) -> Result<bool> {
        self.0.cache(e, a, r, raw, t)
    }
    fn publish(&self, e: &str, p: &ParsedContent, t: i64) -> Result<bool> {
        self.0.publish(e, p, t)
    }
    fn fail_parse(&self, s: &str, c: &str, t: i64) -> Result<()> {
        self.0.fail_parse(s, c, t)
    }
}
impl SharedContentStore<'_> {
    fn lock(&self) -> Result<TimedGuard<'_>> {
        let started = std::time::Instant::now();
        let guard = self
            .0
            .lock()
            .map_err(|_| crate::error::CoreError::LocalStoreFailed)?;
        crate::runtime_metrics::observe("content_db_wait", started.elapsed());
        Ok(TimedGuard {
            guard,
            _timer: crate::runtime_metrics::Timer::new("content_db_hold"),
        })
    }
}
impl DerivedStore for SharedContentStore<'_> {
    fn enqueue_embeddings(&self, t: i64) -> Result<()> {
        self.lock()?.enqueue_embeddings(t)
    }
    fn claim_parse(&self, t: i64) -> Result<Option<ParseClaim>> {
        self.lock()?.claim_index_job(t)
    }
    fn claim_embedding(&self, t: i64) -> Result<Option<EmbeddingClaim>> {
        self.lock()?.claim_embedding_job(t)
    }
    fn model(&self) -> Result<Option<Model>> {
        self.lock()?.active_model()
    }
    fn finish_parse(
        &self,
        c: &ParseClaim,
        p: std::result::Result<&ParsedContent, &str>,
        t: i64,
    ) -> Result<bool> {
        self.lock()?.finish_index_job(c, p, t)
    }
    fn finish_embedding(
        &self,
        c: &EmbeddingClaim,
        p: std::result::Result<&[Segment], &str>,
        t: i64,
    ) -> Result<bool> {
        self.lock()?.finish_embedding_job(c, p, t)
    }
    fn cache(&self, e: &str, a: &str, r: &RemoteEntryRef, b: &[u8], t: i64) -> Result<bool> {
        self.lock()?.cache_raw_source(e, a, r, b, t)
    }
    fn publish(&self, e: &str, p: &ParsedContent, t: i64) -> Result<bool> {
        self.lock()?.publish_ingested_content(e, p, t)
    }
    fn fail_parse(&self, s: &str, c: &str, t: i64) -> Result<()> {
        self.lock()?.fail_queued_parse(s, c, t)
    }
}
fn identity(db: &Database) -> Result<(String, Value)> {
    let (id, c) = db.content_search_identity()?;
    Ok((
        id.profile_id,
        serde_json::json!([id.revision, c, db.semantic_revision()?]),
    ))
}
fn check(db: &Database, r: &Value) -> Result<()> {
    if identity(db)?.1 != *r {
        return Err(crate::error::CoreError::CursorStale.into());
    }
    Ok(())
}
impl SemanticStore for SharedContentStore<'_> {
    fn configure(&self, m: &Model, t: i64) -> Result<Value> {
        self.lock()?.configure_model(m, t)
    }
    fn snapshot(&self, p: &LocalSearchParams) -> Result<SemanticSnapshot> {
        let db = self.lock()?;
        let (profile, revision) = identity(&db)?;
        Ok(SemanticSnapshot {
            profile,
            revision,
            model: db
                .active_model()?
                .ok_or(crate::error::CoreError::ModelUnavailable)?,
            coverage: db.content_index_status(p.account_id.as_deref(), p.mailbox.as_deref())?,
            semantic: db.semantic_status()?,
        })
    }
    fn vectors(
        &self,
        r: &Value,
        m: &str,
        a: i64,
        e: &str,
        p: &LocalSearchParams,
    ) -> Result<Vec<VectorRow>> {
        let db = self.lock()?;
        check(&db, r)?;
        db.vector_page(m, a, e, p)
    }
    fn lexical(&self, r: &Value, p: &LocalSearchParams) -> Result<Vec<(String, String)>> {
        let db = self.lock()?;
        check(&db, r)?;
        db.lexical_candidates(p)
    }
    fn hydrate(&self, r: &Value, refs: &[(String, String)]) -> Result<Vec<Value>> {
        let db = self.lock()?;
        check(&db, r)?;
        refs.iter().map(|(e, c)| db.semantic_hit(e, c)).collect()
    }
}

struct TimedGuard<'a> {
    guard: std::sync::MutexGuard<'a, Database>,
    _timer: crate::runtime_metrics::Timer,
}
impl std::ops::Deref for TimedGuard<'_> {
    type Target = Database;
    fn deref(&self) -> &Database {
        &self.guard
    }
}
impl std::ops::DerefMut for TimedGuard<'_> {
    fn deref_mut(&mut self) -> &mut Database {
        &mut self.guard
    }
}

pub trait JobRetryStore {
    fn retry_parse(&mut self, id: &str) -> Result<Value>;
    fn retry_embedding(&mut self, id: &str) -> Result<Value>;
}
impl JobRetryStore for Database {
    fn retry_parse(&mut self, id: &str) -> Result<Value> {
        self.retry_index_job(id)
    }
    fn retry_embedding(&mut self, id: &str) -> Result<Value> {
        self.retry_embedding_job(id)
    }
}

impl crate::evidence::EvidenceStore for SharedContentStore<'_> {
    fn evidence_snapshot(&self, entry: &str) -> Result<crate::evidence::EvidenceSnapshot> {
        self.lock()?.evidence_snapshot(entry)
    }
    fn evidence_span(
        &self,
        snapshot: &crate::evidence::EvidenceSnapshot,
        doc: &crate::evidence::EvidenceDocument,
        start: usize,
        count: usize,
    ) -> Result<String> {
        self.lock()?.evidence_span(snapshot, doc, start, count)
    }
    fn evidence_validate(&self, snapshot: &crate::evidence::EvidenceSnapshot) -> Result<()> {
        self.lock()?.evidence_validate(snapshot)
    }
}
