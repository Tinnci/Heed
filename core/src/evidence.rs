//! Bounded evidence selection. This service neither runs models nor mutates mail.
use crate::{application::Result, error::CoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const MAX_PASSAGES: usize = 16;
pub const MAX_DOCUMENTS: usize = 8;
pub const MAX_CHARS: usize = 24_000;
pub const PASSAGE_CHARS: usize = 1500;
fn yes() -> bool {
    true
}
fn passages() -> usize {
    MAX_PASSAGES
}
fn documents() -> usize {
    MAX_DOCUMENTS
}
fn chars() -> usize {
    MAX_CHARS
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRequest {
    pub entry_id: String,
    #[serde(default = "yes")]
    pub include_body: bool,
    #[serde(default)]
    pub attachment_ids: Vec<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub if_source_version: Option<i64>,
    #[serde(default = "passages")]
    pub max_passages: usize,
    #[serde(default = "documents")]
    pub max_documents: usize,
    #[serde(default = "chars")]
    pub max_chars: usize,
}
#[derive(Debug, Clone)]
pub struct EvidenceSource {
    pub id: String,
    pub version: i64,
    pub parser_version: i64,
}
#[derive(Debug, Clone)]
pub struct EvidenceDocument {
    pub id: String,
    pub part_key: String,
    pub kind: String,
    pub indexed_chars: usize,
    pub total_chars: usize,
    pub truncated: bool,
    pub page_number: Option<u32>,
    pub section_label: Option<String>,
}
#[derive(Debug, Clone)]
pub struct EvidenceAttachment {
    pub id: String,
    pub part_key: String,
    pub extraction: String,
}
#[derive(Debug, Clone)]
pub struct EvidenceSnapshot {
    pub profile_id: String,
    pub entry_id: String,
    pub account_id: String,
    pub mailbox: String,
    pub source: Option<EvidenceSource>,
    pub documents: Vec<EvidenceDocument>,
    pub attachments: Vec<EvidenceAttachment>,
    pub coverage: Value,
}
/// Each operation is a complete short read; selection runs outside the DB mutex.
pub trait EvidenceStore {
    fn evidence_snapshot(&self, entry: &str) -> Result<EvidenceSnapshot>;
    fn evidence_span(
        &self,
        snapshot: &EvidenceSnapshot,
        doc: &EvidenceDocument,
        start: usize,
        count: usize,
    ) -> Result<String>;
    fn evidence_validate(&self, snapshot: &EvidenceSnapshot) -> Result<()>;
}
fn invalid(message: &str) -> Box<dyn std::error::Error> {
    CoreError::InvalidArgument(message.into()).into()
}
impl EvidenceRequest {
    pub fn validate(&self) -> Result<()> {
        crate::local_application::identifier(&self.entry_id, "entry_id", 1024)?;
        if let Some(account) = &self.account_id {
            crate::local_application::identifier(account, "account_id", 1024)?;
        }
        if self.if_source_version.is_some_and(|v| v < 1)
            || !(1..=MAX_PASSAGES).contains(&self.max_passages)
            || !(1..=MAX_DOCUMENTS).contains(&self.max_documents)
            || !(1..=MAX_CHARS).contains(&self.max_chars)
            || self.attachment_ids.len() > MAX_DOCUMENTS
        {
            return Err(invalid("invalid evidence version or selection budget"));
        }
        let mut ids = HashSet::new();
        for id in &self.attachment_ids {
            crate::local_application::identifier(id, "attachment_id", 1024)?;
            if !ids.insert(id) {
                return Err(invalid("attachment_ids must be unique"));
            }
        }
        if !self.include_body && self.attachment_ids.is_empty() {
            return Err(invalid("select body or at least one attachment"));
        }
        Ok(())
    }
}
fn belongs(doc: &EvidenceDocument, attachment: &EvidenceAttachment) -> bool {
    doc.part_key == attachment.part_key
        || doc
            .part_key
            .strip_prefix(&attachment.part_key)
            .is_some_and(|tail| tail.starts_with('.'))
}
pub fn read(store: &impl EvidenceStore, params: &Value) -> Result<Value> {
    let request: EvidenceRequest =
        serde_json::from_value(params.clone()).map_err(|_| invalid("invalid evidence request"))?;
    select(store, &request)
}
pub fn select(store: &impl EvidenceStore, request: &EvidenceRequest) -> Result<Value> {
    request.validate()?;
    let snapshot = store.evidence_snapshot(&request.entry_id)?;
    if request
        .account_id
        .as_ref()
        .is_some_and(|id| id != &snapshot.account_id)
    {
        return Err(CoreError::NotFound.into());
    }
    if request
        .if_source_version
        .is_some_and(|v| snapshot.source.as_ref().is_none_or(|s| s.version != v))
    {
        return Err(CoreError::ContentChanged.into());
    }
    let attachments: Vec<_> = request
        .attachment_ids
        .iter()
        .map(|id| {
            snapshot
                .attachments
                .iter()
                .find(|a| &a.id == id)
                .ok_or_else(|| CoreError::NotFound.into())
        })
        .collect::<Result<_>>()?;
    let mut selected: Vec<_> = snapshot
        .documents
        .iter()
        .filter(|d| {
            (request.include_body && d.kind == "body") || attachments.iter().any(|a| belongs(d, a))
        })
        .collect();
    selected.sort_by(|a, b| {
        (a.kind != "body", &a.part_key, a.page_number, &a.id).cmp(&(
            b.kind != "body",
            &b.part_key,
            b.page_number,
            &b.id,
        ))
    });
    let mut omissions = Vec::new();
    for a in &attachments {
        if !selected.iter().any(|d| belongs(d, a)) {
            omissions.push(json!({"document_id":null,"attachment_id":a.id,"reason":"unavailable_text","extraction":a.extraction,"omitted_chars":null}));
        }
    }
    if request.include_body && !selected.iter().any(|d| d.kind == "body") {
        omissions.push(json!({"document_id":null,"attachment_id":null,"reason":"body_unavailable","extraction":snapshot.coverage["state"],"omitted_chars":null}));
    }
    let eligible_count = selected.len();
    for d in selected.iter().skip(request.max_documents) {
        omissions.push(json!({"document_id":d.id,"attachment_id":null,"reason":"document_budget","extraction":null,"omitted_chars":d.total_chars}));
    }
    selected.truncate(request.max_documents);
    let mut offsets = vec![0; selected.len()];
    let mut output = Vec::new();
    let mut used = 0;
    loop {
        let mut advanced = false;
        for (index, doc) in selected.iter().enumerate() {
            if output.len() >= request.max_passages || used >= request.max_chars {
                break;
            }
            let start = offsets[index];
            if start >= doc.indexed_chars {
                continue;
            }
            let count = (doc.indexed_chars - start)
                .min(PASSAGE_CHARS)
                .min(request.max_chars - used);
            let text = store.evidence_span(&snapshot, doc, start, count)?;
            if text.chars().count() != count {
                return Err(CoreError::ContentChanged.into());
            }
            let end = start + count;
            let source = snapshot.source.as_ref().ok_or(CoreError::ContentChanged)?;
            let id = crate::content::stable_id(&[
                &snapshot.profile_id,
                &snapshot.entry_id,
                &source.id,
                &source.version.to_string(),
                &source.parser_version.to_string(),
                &doc.id,
                &start.to_string(),
                &end.to_string(),
                &crate::content::digest(text.as_bytes()),
            ]);
            let sections = sections(&text, start);
            output.push(json!({"id":id,"document_id":doc.id,"part_key":doc.part_key,"kind":doc.kind,"text":text,"text_sha256":crate::content::digest(text.as_bytes()),
                "locator":{"document_id":doc.id,"unit":"unicode_codepoint","start":start,"end":end,"page_number":doc.page_number,"section_label":doc.section_label},"sections":sections}));
            offsets[index] = end;
            used += count;
            advanced = true;
        }
        if !advanced || output.len() >= request.max_passages || used >= request.max_chars {
            break;
        }
    }
    for (doc, end) in selected.iter().zip(&offsets) {
        if *end < doc.indexed_chars {
            omissions.push(json!({"document_id":doc.id,"attachment_id":null,"reason":"passage_or_text_budget","extraction":null,"omitted_chars":doc.indexed_chars-end}));
        }
        if doc.truncated || doc.total_chars > doc.indexed_chars {
            omissions.push(json!({"document_id":doc.id,"attachment_id":null,"reason":"extraction_truncated","extraction":"truncated","omitted_chars":doc.total_chars.saturating_sub(doc.indexed_chars)}));
        }
    }
    store.evidence_validate(&snapshot)?;
    let mut packet = json!({"schema_version":"1.0","policy":"summary_round_robin_v1","source_trust":"untrusted","profile_id":snapshot.profile_id,"entry_id":snapshot.entry_id,
        "account_id":snapshot.account_id,"mailbox":snapshot.mailbox,"source_id":snapshot.source.as_ref().map(|s|&s.id),"source_version":snapshot.source.as_ref().map(|s|s.version),
        "parser_version":snapshot.source.as_ref().map(|s|s.parser_version),"scope":{"include_body":request.include_body,"attachment_ids":request.attachment_ids},
        "budgets":{"max_passages":request.max_passages,"max_documents":request.max_documents,"max_chars":request.max_chars},
        "passages":output,"omissions":omissions,"coverage":{"extraction":snapshot.coverage,"selected_text_complete":omissions.is_empty(),"eligible_documents":eligible_count,"selected_documents":selected.len(),"selected_chars":used,"remote_completeness":"unknown","token_budget_applied":false}});
    let packet_id = crate::content::digest(&serde_json::to_vec(&packet)?);
    packet["packet_id"] = json!(packet_id);
    Ok(packet)
}
// Heuristics annotate original spans; they do not discard quotes or claim authorship.
fn sections(text: &str, offset: usize) -> Vec<Value> {
    let mut result = Vec::new();
    let mut start = offset;
    let mut signature = false;
    for line in text.split_inclusive('\n') {
        if line.trim_end() == "-- " || line.trim_end_matches(['\r', '\n']) == "-- " {
            signature = true;
        }
        let kind = if signature {
            "signature_candidate"
        } else if line.trim_start().starts_with('>') {
            "quoted_line"
        } else {
            "unclassified"
        };
        let end = start + line.chars().count();
        if let Some(last) = result.last_mut().filter(|v: &&mut Value| v["kind"] == kind) {
            last["end"] = json!(end);
        } else {
            result.push(json!({"kind":kind,"start":start,"end":end}));
        }
        start = end;
    }
    result
}
