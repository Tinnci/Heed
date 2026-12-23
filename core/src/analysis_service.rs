//! Experimental cited summaries: durable requests and immutable input evidence.
//! Citation membership is validated here; factual entailment needs model evaluation.
use crate::{
    analysis_backend::{
        self, AnalysisError, AnalysisEvidence, AnalysisManifest, AnalysisOutput,
        LocalAnalysisBackend,
    },
    application::Result,
    error::CoreError,
    evidence::{EvidenceRequest, EvidenceStore},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
pub const TASK: &str = "email_summary_v2";
pub const QUESTION_TASK: &str = "email_question_v1";
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnalysisTask {
    Summary,
    Question { question: String },
}
impl AnalysisTask {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Summary => TASK,
            Self::Question { .. } => QUESTION_TASK,
        }
    }
    pub fn validate(&self) -> Result<()> {
        if let Self::Question { question } = self
            && (question.trim().is_empty() || question.len() > 1024 || question.contains('\0'))
        {
            return Err(CoreError::InvalidArgument(
                "question must contain 1..1024 UTF-8 bytes without NUL".into(),
            )
            .into());
        }
        Ok(())
    }
}
pub const MAX_PENDING: i64 = 32;
pub const MAX_PACKET_BYTES: usize = 196608;
#[derive(Clone, Debug)]
pub struct ConfiguredAnalysisModel {
    pub id: String,
    pub directory: String,
    pub manifest: AnalysisManifest,
}
#[derive(Clone, Debug)]
pub struct ClaimedAnalysis {
    pub job_id: String,
    pub lease_token: String,
    pub model_id: String,
    pub evidence: Value,
    pub task: AnalysisTask,
}
pub trait AnalysisStore {
    fn configure_analysis_model(
        &self,
        directory: &str,
        manifest: &AnalysisManifest,
        now: i64,
    ) -> Result<Value>;
    fn analysis_model(&self) -> Result<Option<ConfiguredAnalysisModel>>;
    fn replay_analysis(&self, request_id: &str, payload_hash: &str) -> Result<Option<Value>>;
    fn submit_analysis(
        &self,
        request_id: &str,
        payload_hash: &str,
        packet: &Value,
        model_id: &str,
        now: i64,
    ) -> Result<Value>;
    fn submit_task_analysis(
        &self,
        request_id: &str,
        payload_hash: &str,
        packet: &Value,
        model_id: &str,
        task: &AnalysisTask,
        now: i64,
    ) -> Result<Value>;
    fn pending_analysis(&self) -> Result<bool>;
    fn claim_analysis(
        &self,
        model_id: &str,
        now: i64,
        background: bool,
    ) -> Result<Option<ClaimedAnalysis>>;
    fn finish_analysis(
        &self,
        claim: &ClaimedAnalysis,
        output: std::result::Result<&AnalysisOutput, &str>,
        now: i64,
    ) -> Result<Value>;
    fn get_analysis_job(&self, id: &str) -> Result<Value>;
    fn read_analysis_result(&self, id: &str) -> Result<Value>;
    fn cancel_analysis_job(&self, id: &str, now: i64) -> Result<Value>;
}
pub trait AnalysisGenerator {
    fn identity(&self) -> String;
    fn generate(
        &self,
        evidence: &[AnalysisEvidence],
        cancelled: &AtomicBool,
    ) -> std::result::Result<AnalysisOutput, AnalysisError>;
    fn generate_task(
        &self,
        task: &AnalysisTask,
        evidence: &[AnalysisEvidence],
        cancelled: &AtomicBool,
    ) -> std::result::Result<AnalysisOutput, AnalysisError> {
        match task {
            AnalysisTask::Summary => self.generate(evidence, cancelled),
            AnalysisTask::Question { .. } => Err(AnalysisError::InvalidInput),
        }
    }
}
pub fn model_identity(manifest: &AnalysisManifest) -> String {
    crate::content::digest(&serde_json::to_vec(manifest).expect("analysis manifest serialization"))
}
impl AnalysisGenerator for LocalAnalysisBackend {
    fn identity(&self) -> String {
        model_identity(self.manifest())
    }
    fn generate(
        &self,
        evidence: &[AnalysisEvidence],
        cancelled: &AtomicBool,
    ) -> std::result::Result<AnalysisOutput, AnalysisError> {
        LocalAnalysisBackend::generate(self, evidence, cancelled)
    }
    fn generate_task(
        &self,
        task: &AnalysisTask,
        evidence: &[AnalysisEvidence],
        cancelled: &AtomicBool,
    ) -> std::result::Result<AnalysisOutput, AnalysisError> {
        LocalAnalysisBackend::generate_for_task(self, task, evidence, cancelled)
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobParams {
    pub job_id: String,
}
fn job_id(params: &Value) -> Result<String> {
    let p: JobParams = serde_json::from_value(params.clone())
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    uuid::Uuid::parse_str(&p.job_id)
        .map_err(|_| CoreError::InvalidArgument("job_id must be a UUID".into()))?;
    Ok(uuid::Uuid::parse_str(&p.job_id)
        .expect("validated job UUID")
        .to_string())
}
pub fn analyze(
    store: &(impl AnalysisStore + EvidenceStore),
    params: &Value,
    now: i64,
) -> Result<Value> {
    request_analysis(store, params, AnalysisTask::Summary, now)
}
/// Answer only from the selected cached body and explicitly included attachments.
/// This service performs no profile-wide retrieval or remote fetching.
pub fn answer_message(
    store: &(impl AnalysisStore + EvidenceStore),
    params: &Value,
    now: i64,
) -> Result<Value> {
    let mut args = params
        .as_object()
        .cloned()
        .ok_or_else(|| CoreError::InvalidArgument("expected question parameters".into()))?;
    let question = args
        .remove("question")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| CoreError::InvalidArgument("question is required".into()))?;
    request_analysis(
        store,
        &Value::Object(args),
        AnalysisTask::Question { question },
        now,
    )
}
fn request_analysis(
    store: &(impl AnalysisStore + EvidenceStore),
    params: &Value,
    task: AnalysisTask,
    now: i64,
) -> Result<Value> {
    task.validate()?;
    let mut args = params
        .as_object()
        .cloned()
        .ok_or_else(|| CoreError::InvalidArgument("expected analysis parameters".into()))?;
    let request_id = args
        .remove("request_id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| CoreError::InvalidArgument("request_id is required".into()))?;
    let request_id = uuid::Uuid::parse_str(&request_id)
        .map_err(|_| CoreError::InvalidArgument("request_id must be a UUID".into()))?
        .to_string();
    let request: EvidenceRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    request.validate()?;
    // Task version and payload are part of the command identity, independently
    // of the immutable evidence snapshot captured for this one message.
    let payload_hash = crate::content::digest(&serde_json::to_vec(&json!({
        "task":task.id(),"task_payload":task,"params":Value::Object(args.clone())
    }))?);
    if let Some(receipt) = store.replay_analysis(&request_id, &payload_hash)? {
        return Ok(receipt);
    }
    let model = store.analysis_model()?.ok_or(CoreError::ModelUnavailable)?;
    let packet = crate::evidence::read(store, &serde_json::to_value(&request)?)?;
    if packet["passages"].as_array().is_none_or(Vec::is_empty) {
        return Err(
            CoreError::InvalidArgument("no cached evidence available for analysis".into()).into(),
        );
    }
    if serde_json::to_vec(&packet)?.len() > MAX_PACKET_BYTES {
        return Err(CoreError::ResponseTooLarge.into());
    }
    store.submit_task_analysis(&request_id, &payload_hash, &packet, &model.id, &task, now)
}
pub fn get_job(store: &impl AnalysisStore, params: &Value) -> Result<Value> {
    store.get_analysis_job(&job_id(params)?)
}
pub fn read_result(store: &impl AnalysisStore, params: &Value) -> Result<Value> {
    store.read_analysis_result(&job_id(params)?)
}
pub fn cancel(store: &impl AnalysisStore, params: &Value, now: i64) -> Result<Value> {
    store.cancel_analysis_job(&job_id(params)?, now)
}
pub fn backend_error(error: &AnalysisError) -> CoreError {
    match error {
        AnalysisError::InvalidManifest | AnalysisError::AssetMismatch => CoreError::InvalidModel,
        AnalysisError::Unavailable => CoreError::ModelUnavailable,
        AnalysisError::Timeout => CoreError::TaskTimeout,
        AnalysisError::Cancelled => CoreError::TaskCancelled,
        AnalysisError::InvalidOutput => CoreError::InvalidAnalysisOutput,
        AnalysisError::InputTooLarge => CoreError::ContentTooLarge,
        _ => CoreError::AnalysisFailed,
    }
}
pub fn model_evidence(packet: &Value) -> Result<Vec<AnalysisEvidence>> {
    packet["passages"]
        .as_array()
        .ok_or(CoreError::InvalidAnalysisOutput)?
        .iter()
        .map(|p| {
            Ok(AnalysisEvidence {
                id: p["id"]
                    .as_str()
                    .ok_or(CoreError::InvalidAnalysisOutput)?
                    .into(),
                text: p["text"]
                    .as_str()
                    .ok_or(CoreError::InvalidAnalysisOutput)?
                    .into(),
            })
        })
        .collect()
}
/// At most one job. The caller owns admission and the worker cancellation signal.
pub fn run_next(
    store: &impl AnalysisStore,
    backend: &impl AnalysisGenerator,
    cancelled: &AtomicBool,
    now: i64,
    background: bool,
    started: &dyn Fn(&str),
) -> Result<Value> {
    let started_at = Instant::now();
    if cancelled.load(Ordering::Acquire) {
        return Err(CoreError::TaskCancelled.into());
    }
    let Some(claim) = store.claim_analysis(&backend.identity(), now, background)? else {
        return Ok(json!({"processed":false}));
    };
    started(&claim.job_id);
    let current = store.get_analysis_job(&claim.job_id)?;
    if current["state"] != "running" || current["freshness"] != "current" {
        return store.finish_analysis(
            &claim,
            Err("TASK_CANCELLED"),
            now.saturating_add(started_at.elapsed().as_secs() as i64),
        );
    }
    let outcome = (|| -> Result<AnalysisOutput> {
        let evidence = model_evidence(&claim.evidence)?;
        let output = backend
            .generate_task(&claim.task, &evidence, cancelled)
            .map_err(|e| backend_error(&e))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(CoreError::TaskCancelled.into());
        }
        analysis_backend::validate_output(&serde_json::to_vec(&output)?, &evidence)
            .map_err(|_| CoreError::InvalidAnalysisOutput)?;
        Ok(output)
    })();
    let error_code = outcome.as_ref().err().map(|e| {
        e.downcast_ref::<CoreError>()
            .map_or("ANALYSIS_FAILED", CoreError::code)
    });
    store.finish_analysis(
        &claim,
        outcome
            .as_ref()
            .map_err(|_| error_code.unwrap_or("ANALYSIS_FAILED")),
        now.saturating_add(started_at.elapsed().as_secs() as i64),
    )
}
