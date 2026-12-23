//! Local semantic/hybrid retrieval. Expensive inference and cosine scans run outside
//! the SQLite mutex; revision checks fence every page and final result hydration.
use crate::{
    application::{self, LocalSearchParams, Result, SearchPagination},
    db::Database,
    embedding::{self, Model, Segment, Worker},
    error::CoreError,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Engine {
    worker: Option<(String, Worker)>,
    prefer_embedding: bool,
}
impl Engine {
    pub fn prefers_embedding(&self) -> bool {
        self.prefer_embedding
    }
    pub fn claimed(&mut self, embedding: bool) {
        self.prefer_embedding = !embedding;
    }
    pub fn embed(
        &mut self,
        executable: &Path,
        model: &Model,
        kind: &str,
        text: &str,
    ) -> Result<Vec<Segment>> {
        self.embed_controlled(executable, model, kind, text, &|| false)
    }
    pub fn embed_controlled(
        &mut self,
        executable: &Path,
        model: &Model,
        kind: &str,
        text: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<Segment>> {
        if self
            .worker
            .as_ref()
            .is_none_or(|(id, _)| id != &model.model_id)
        {
            self.worker = None;
            self.worker = Some((
                model.model_id.clone(),
                Worker::start_controlled(executable, model, cancelled)?,
            ));
        }
        let result = self
            .worker
            .as_mut()
            .unwrap()
            .1
            .embed_controlled(kind, text, cancelled);
        if result.is_err() {
            self.worker = None;
        }
        result
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    directory: String,
}
pub fn configure(db: &Arc<Mutex<Database>>, value: &Value) -> Result<Value> {
    configure_store(&crate::content_ports::SharedContentStore(db), value)
}
pub fn configure_store(
    store: &impl crate::content_ports::SemanticStore,
    value: &Value,
) -> Result<Value> {
    let p: Configure = serde_json::from_value(value.clone())
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    if p.directory.len() > 4096 || p.directory.contains('\0') {
        return Err(CoreError::InvalidArgument("model path exceeds bounds".into()).into());
    }
    if !cfg!(feature = "local-embeddings") {
        return Err(CoreError::ModelUnavailable.into());
    }
    let model = Model::load(Path::new(&p.directory))?;
    store.configure(&model, now())
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |v| v.as_secs() as i64)
}
#[derive(Clone)]
struct Candidate {
    chunk: String,
    score: f64,
}
fn better(a: &Candidate, b: &Candidate) -> bool {
    a.score > b.score || (a.score == b.score && a.chunk < b.chunk)
}

pub fn search(
    db: &Arc<Mutex<Database>>,
    engine: &Mutex<Engine>,
    executable: &Path,
    value: &Value,
) -> Result<Value> {
    search_store(
        &crate::content_ports::SharedContentStore(db),
        engine,
        executable,
        value,
    )
}
pub fn search_store(
    store: &impl crate::content_ports::SemanticStore,
    engine: &Mutex<Engine>,
    executable: &Path,
    value: &Value,
) -> Result<Value> {
    search_controlled(store, engine, executable, value, &|| false)
}
pub fn search_controlled(
    store: &impl crate::content_ports::SemanticStore,
    engine: &Mutex<Engine>,
    executable: &Path,
    value: &Value,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value> {
    let p: LocalSearchParams = serde_json::from_value(value.clone())
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    if !matches!(p.mode.as_str(), "semantic" | "hybrid") {
        return Err(CoreError::InvalidArgument("mode must be semantic or hybrid".into()).into());
    }
    let mut validated = p.clone();
    validated.mode = "lexical".into();
    application::validate_search(&validated)?;
    if p.query.trim().is_empty() {
        return Err(
            CoreError::InvalidArgument("semantic search requires a nonempty query".into()).into(),
        );
    }
    let crate::content_ports::SemanticSnapshot {
        profile,
        revision,
        model,
        coverage,
        semantic,
    } = store.snapshot(&p)?;
    let paging = SearchPagination::new(&p, &profile, Some("semantic_messages"), revision.clone())?;
    if paging.offset >= 500 {
        return Err(CoreError::InvalidArgument(
            "retrieval window is limited to 500 messages".into(),
        )
        .into());
    }
    let query = engine
        .try_lock()
        .map_err(|_| CoreError::Busy)?
        .embed_controlled(executable, &model, "query", &p.query, cancelled)?;
    let query = &query[0].vector;
    let started = Instant::now();
    let (mut after, mut after_entry) = (0, String::new());
    let mut best: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut scanned = 0;
    loop {
        if cancelled() {
            return Err(CoreError::TaskCancelled.into());
        }
        if started.elapsed() > Duration::from_secs(20) || scanned > 250000 {
            return Err(CoreError::SearchBudgetExceeded.into());
        }
        let rows = store.vectors(&revision, &model.model_id, after, &after_entry, &p)?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            after = row.id;
            after_entry = row.entry_id.clone();
            scanned += 1;
            if row.vector.len() != embedding::DIMENSION * 4 {
                return Err(CoreError::EmbeddingFailed.into());
            }
            let mut score = 0_f64;
            let mut norm = 0_f64;
            for (i, b) in row.vector.as_chunks::<4>().0.iter().enumerate() {
                let f = f32::from_le_bytes(*b);
                if !f.is_finite() {
                    return Err(CoreError::EmbeddingFailed.into());
                }
                score += query[i] as f64 * f as f64;
                norm += f as f64 * f as f64;
            }
            if (norm - 1.0).abs() > 0.01 {
                return Err(CoreError::EmbeddingFailed.into());
            }
            let candidate = Candidate {
                chunk: row.chunk_id,
                score: score.clamp(-1.0, 1.0),
            };
            if best
                .get(&row.entry_id)
                .is_none_or(|old| better(&candidate, old))
            {
                best.insert(row.entry_id, candidate);
            }
            if best.len() > 500 {
                let worst = best
                    .iter()
                    .min_by(|(ia, a), (ib, b)| {
                        a.score
                            .total_cmp(&b.score)
                            .then_with(|| b.chunk.cmp(&a.chunk))
                            .then_with(|| ib.cmp(ia))
                    })
                    .unwrap()
                    .0
                    .clone();
                best.remove(&worst);
            }
        }
    }
    let mut semantic_rank: Vec<_> = best.into_iter().collect();
    semantic_rank.sort_by(|(ia, a), (ib, b)| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.chunk.cmp(&b.chunk))
            .then_with(|| ia.cmp(ib))
    });
    let mut union: BTreeMap<String, (Candidate, Option<usize>, Option<usize>)> = BTreeMap::new();
    for (i, (entry, candidate)) in semantic_rank.into_iter().enumerate() {
        union.insert(entry, (candidate, Some(i + 1), None));
    }
    if p.mode == "hybrid" {
        let lexical = store.lexical(&revision, &p)?;
        let mut rank = 0;
        for (entry, chunk) in lexical {
            if union.get(&entry).is_some_and(|(_, _, r)| r.is_some()) {
                continue;
            }
            rank += 1;
            if rank > 500 {
                break;
            }
            let item = union
                .entry(entry)
                .or_insert((Candidate { chunk, score: 0.0 }, None, None));
            item.2 = Some(rank);
        }
    }
    let mut ranked: Vec<_> = union.into_iter().collect();
    let rank_score = |x: &(Candidate, Option<usize>, Option<usize>)| {
        if p.mode == "hybrid" {
            x.1.map_or(0.0, |r| 1.0 / (60.0 + r as f64))
                + x.2.map_or(0.0, |r| 1.0 / (60.0 + r as f64))
        } else {
            x.0.score
        }
    };
    ranked.sort_by(|(ia, a), (ib, b)| {
        rank_score(b)
            .total_cmp(&rank_score(a))
            .then_with(|| a.0.chunk.cmp(&b.0.chunk))
            .then_with(|| ia.cmp(ib))
    });
    ranked.truncate(500);
    let more = ranked.len() > paging.offset + p.limit;
    let selected: Vec<_> = ranked
        .into_iter()
        .skip(paging.offset)
        .take(p.limit)
        .collect();
    let refs: Vec<_> = selected
        .iter()
        .map(|(e, (c, _, _))| (e.clone(), c.chunk.clone()))
        .collect();
    let hydrated = store.hydrate(&revision, &refs)?;
    let mut items = Vec::new();
    for ((_, (candidate, srank, lrank)), mut item) in selected.into_iter().zip(hydrated) {
        item["relevance"] = json!({"method":if p.mode=="hybrid" {"rrf"} else {"cosine"},"score":rank_score(&(candidate.clone(),srank,lrank)),
            "components":{"semantic_rank":srank,"lexical_rank":lrank,"cosine":srank.map(|_|candidate.score),"rrf_k":60,"model_id":model.model_id}});
        items.push(item);
    }
    Ok(
        json!({"schema_version":"1.0","source_trust":"untrusted","items":items,"page":{"next_cursor":paging.next(more,p.limit)?},
        "meta":{"entry_revision":revision[0],"content_revision":revision[1],"has_more":more,"coverage":coverage,
            "retrieval":{"mode":p.mode,"model_id":model.model_id,"semantic_revision":revision[2],"indexed_chunks":semantic["indexed_chunks"],"vectors_scanned":scanned,
                "aggregation":"best_chunk_per_entry","max_results":500,"lexical_chunk_window":5000,"index_coverage_scope":"active_profile","scan_complete":true,"scores_are_probabilities":false}}}),
    )
}
