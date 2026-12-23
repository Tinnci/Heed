//! Local content application services, shared by CLI/GUI and optional owner workers.
use crate::{
    application::Result,
    content,
    db::{Database, RemoteEntryRef},
    error::CoreError,
    parse_worker,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |v| v.as_secs() as i64)
}
fn count_default() -> usize {
    4000
}
fn bytes_default() -> usize {
    32768
}
fn jobs_default() -> usize {
    20
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    entry_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobId {
    id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentRead {
    entry_id: String,
    id: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "count_default")]
    max_chars: usize,
    #[serde(default)]
    if_source_version: Option<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentRead {
    entry_id: String,
    id: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "bytes_default")]
    max_bytes: usize,
    #[serde(default)]
    if_source_version: Option<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Jobs {
    #[serde(default = "jobs_default")]
    limit: usize,
}
fn params<T: for<'de> Deserialize<'de>>(value: &Value) -> Result<T> {
    for key in ["entry_id", "id"] {
        if value
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() > 1024 || s.contains('\0'))
        {
            return Err(CoreError::InvalidArgument(
                "identifier exceeds 1024 bytes or contains NUL".into(),
            )
            .into());
        }
    }
    serde_json::from_value(value.clone())
        .map_err(|e| CoreError::InvalidArgument(e.to_string()).into())
}
pub fn read(
    db: &impl crate::content_ports::ContentReadStore,
    method: &str,
    value: &Value,
) -> Result<Value> {
    match method {
        "search_content" => {
            crate::content_search::ContentSearchService::new(db).search(&params(value)?)
        }
        "get_content_manifest" => db.manifest(&params::<Entry>(value)?.entry_id),
        "read_document" => {
            let p: DocumentRead = params(value)?;
            content::validate_range(p.offset, p.max_chars, 32000, p.if_source_version)?;
            db.document(
                &p.entry_id,
                &p.id,
                p.offset,
                p.max_chars,
                p.if_source_version,
            )
        }
        "read_attachment" => {
            let p: AttachmentRead = params(value)?;
            content::validate_range(p.offset, p.max_bytes, 262144, p.if_source_version)?;
            db.attachment(
                &p.entry_id,
                &p.id,
                p.offset,
                p.max_bytes,
                p.if_source_version,
            )
        }
        "get_index_jobs" => Ok(json!({"items":db.jobs(params::<Jobs>(value)?.limit)?})),
        "get_semantic_status" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Empty {}
            let _: Empty = params(value)?;
            db.semantic_status()
        }
        _ => Err(CoreError::InvalidArgument("unknown content use case".into()).into()),
    }
}
pub fn retry(db: &mut impl crate::content_ports::JobRetryStore, value: &Value) -> Result<Value> {
    let id = params::<JobId>(value)?.id;
    if id.starts_with("embed:") {
        db.retry_embedding(&id)
    } else {
        db.retry_parse(&id)
    }
}
pub fn ingest(
    db: &Arc<Mutex<Database>>,
    executable: &Path,
    entry: &str,
    account: &str,
    reference: &RemoteEntryRef,
    raw: &[u8],
) -> Result<Value> {
    ingest_store(
        &crate::content_ports::SharedContentStore(db),
        executable,
        entry,
        account,
        reference,
        raw,
    )
}
pub fn ingest_store(
    store: &impl crate::content_ports::DerivedStore,
    executable: &Path,
    entry: &str,
    account: &str,
    reference: &RemoteEntryRef,
    raw: &[u8],
) -> Result<Value> {
    let changed = store.cache(entry, account, reference, raw, now())?;
    let parsed = match parse_worker::parse_isolated(executable, raw, parse_worker::WALL_TIME) {
        Ok(value) => value,
        Err(error) => {
            let code = error
                .downcast_ref::<CoreError>()
                .map_or("PARSE_FAILED", CoreError::code);
            store.fail_parse(&content::digest(raw), code, now())?;
            return Err(error);
        }
    };
    let indexed = store.publish(entry, &parsed, now())?;
    Ok(
        json!({"entry_id":entry,"cached":true,"changed":changed||indexed,"source_id":parsed.source_id,"parser_version":parsed.parser_version}),
    )
}
pub fn run_jobs(db: &Arc<Mutex<Database>>, executable: &Path, value: &Value) -> Result<Value> {
    run_jobs_with_embeddings(
        db,
        executable,
        value,
        &Mutex::new(crate::semantic_service::Engine::default()),
    )
}
pub fn run_jobs_with_embeddings(
    db: &Arc<Mutex<Database>>,
    executable: &Path,
    value: &Value,
    engine: &Mutex<crate::semantic_service::Engine>,
) -> Result<Value> {
    run_store(
        &crate::content_ports::SharedContentStore(db),
        executable,
        value,
        engine,
    )
}
pub fn run_store(
    store: &impl crate::content_ports::DerivedStore,
    executable: &Path,
    value: &Value,
    engine: &Mutex<crate::semantic_service::Engine>,
) -> Result<Value> {
    run_controlled(store, executable, value, engine, &|| false)
}
pub fn run_controlled(
    store: &impl crate::content_ports::DerivedStore,
    executable: &Path,
    value: &Value,
    engine: &Mutex<crate::semantic_service::Engine>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value> {
    let p: Jobs = params(value)?;
    if !(1..=100).contains(&p.limit) {
        return Err(CoreError::InvalidArgument("limit must be 1..100".into()).into());
    }
    if cancelled() {
        return Err(CoreError::TaskCancelled.into());
    }
    // Reserve the worker before claiming any lease. Library callers also get
    // CORE_BUSY without leaving a claimed task running or marking it failed.
    let mut engine = engine.try_lock().map_err(|_| CoreError::Busy)?;
    let (mut processed, mut succeeded, mut failed, mut obsolete) = (0, 0, 0, 0);
    let started = Instant::now();
    let mut budget_exhausted = false;
    store.enqueue_embeddings(now())?;
    for _ in 0..p.limit {
        if cancelled() {
            return Err(CoreError::TaskCancelled.into());
        }
        // A batch may finish its current 15s job, but cannot claim work forever or
        // exceed the shared transport's 90s response deadline with limit=100.
        if started.elapsed() >= Duration::from_secs(20) {
            budget_exhausted = true;
            break;
        }
        let mut claim = None;
        let mut embedded = None;
        if !engine.prefers_embedding() {
            claim = store.claim_parse(now())?;
        }
        if claim.is_none() && cfg!(feature = "local-embeddings") {
            embedded = store.claim_embedding(now())?;
        }
        if claim.is_none() && embedded.is_none() {
            claim = store.claim_parse(now())?;
        }
        if let Some(embedding) = embedded {
            engine.claimed(true);
            let result: Result<Vec<crate::embedding::Segment>> = (|| {
                let model = store.model()?.ok_or(CoreError::ModelUnavailable)?;
                if model.model_id != embedding.model_id {
                    return Err(CoreError::ContentChanged.into());
                }
                engine.embed_controlled(executable, &model, "passage", &embedding.text, cancelled)
            })();
            let accepted = store.finish_embedding(
                &embedding,
                result.as_ref().map(Vec::as_slice).map_err(|e| {
                    e.downcast_ref::<CoreError>()
                        .map_or("EMBEDDING_FAILED", CoreError::code)
                }),
                now(),
            )?;
            processed += 1;
            if !accepted {
                obsolete += 1;
            } else if result.is_ok() {
                succeeded += 1;
            } else {
                failed += 1;
            }
            if cancelled() {
                return Err(CoreError::TaskCancelled.into());
            }
            continue;
        }
        let Some(claim) = claim else { break };
        engine.claimed(false);
        let parsed = if claim.byte_len > content::MAX_MIME_BYTES {
            Err(CoreError::ContentTooLarge.into())
        } else if claim.parser_version == content::PARSER_VERSION {
            parse_worker::parse_controlled(
                executable,
                &claim.raw,
                parse_worker::WALL_TIME,
                cancelled,
            )
        } else {
            Err(CoreError::ParseFailed.into())
        };
        let result = parsed.as_ref().map_err(|e| {
            e.downcast_ref::<CoreError>()
                .map_or("PARSE_FAILED", CoreError::code)
        });
        let accepted = store.finish_parse(&claim, result, now())?;
        if accepted && parsed.is_ok() {
            store.enqueue_embeddings(now())?;
        }
        processed += 1;
        if !accepted {
            obsolete += 1;
        } else if parsed.is_ok() {
            succeeded += 1;
        } else {
            failed += 1;
        }
        if cancelled() {
            return Err(CoreError::TaskCancelled.into());
        }
        // Bound each batch and yield the database between CPU jobs and short commits.
        std::thread::yield_now();
    }
    Ok(
        json!({"processed":processed,"succeeded":succeeded,"failed":failed,"obsolete":obsolete,"budget_exhausted":budget_exhausted}),
    )
}
