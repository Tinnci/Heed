//! Explicit multi-email evidence over cached sources only. Fixed equal budget
//! reservations prevent one source from consuming another source's allocation.
//! Unused reservations are not redistributed; omissions remain visible per source.
use crate::{
    application::Result,
    error::CoreError,
    evidence::{EvidenceRequest, EvidenceSnapshot, EvidenceStore},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_BYTES: usize = 512 * 1024;
fn yes() -> bool {
    true
}
fn passages() -> usize {
    16
}
fn characters() -> usize {
    24_000
}
fn documents() -> usize {
    8
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    entry_id: String,
    #[serde(default = "yes")]
    include_body: bool,
    #[serde(default)]
    attachment_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    if_source_version: Option<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    account_id: String,
    selections: Vec<Selection>,
    #[serde(default = "passages")]
    max_passages: usize,
    #[serde(default = "characters")]
    max_chars: usize,
    #[serde(default = "documents")]
    max_documents: usize,
}
fn invalid(message: &str) -> Box<dyn std::error::Error> {
    CoreError::InvalidArgument(message.into()).into()
}
fn allocation(total: usize, count: usize, ordinal: usize) -> usize {
    total / count + usize::from(ordinal < total % count)
}

/// Returns exact per-message packets and a flattened, attributed passage view.
/// All three budgets apply to the entire response, not to each selected email.
/// Caller order determines only remainder allocation (at most one unit extra).
/// A source change invalidates the whole response; this does not claim remote
/// completeness, generated answers, conversation membership, or model confidence.
pub fn read(store: &impl EvidenceStore, params: &Value) -> Result<Value> {
    let request: Request = serde_json::from_value(params.clone())
        .map_err(|_| invalid("invalid scoped evidence parameters"))?;
    crate::local_application::identifier(&request.account_id, "account_id", 1024)?;
    let count = request.selections.len();
    if count == 0
        || count > 8
        || !(1..=16).contains(&request.max_passages)
        || !(1..=24_000).contains(&request.max_chars)
        || !(1..=8).contains(&request.max_documents)
    {
        return Err(invalid("invalid scoped selection count or global budget"));
    }
    if count > request.max_passages || count > request.max_documents || count > request.max_chars {
        return Err(invalid(
            "each selected email requires a passage, document and character reservation",
        ));
    }
    let mut entries = HashSet::new();
    let mut requests = Vec::with_capacity(count);
    for (ordinal, selected) in request.selections.iter().enumerate() {
        if !entries.insert(selected.entry_id.as_str()) {
            return Err(invalid(
                "scoped selections must have unique entry_id values",
            ));
        }
        let selection = EvidenceRequest {
            entry_id: selected.entry_id.clone(),
            include_body: selected.include_body,
            attachment_ids: selected.attachment_ids.clone(),
            account_id: Some(request.account_id.clone()),
            if_source_version: selected.if_source_version,
            max_passages: allocation(request.max_passages, count, ordinal),
            max_documents: allocation(request.max_documents, count, ordinal),
            max_chars: allocation(request.max_chars, count, ordinal),
        };
        selection.validate()?;
        requests.push(selection);
    }
    // Capture the whole starting scope before hydrating any message. The shared
    // port owns short DB locks; no lock is held while selecting or encoding.
    let mut snapshots: Vec<EvidenceSnapshot> = Vec::with_capacity(count);
    let mut profile: Option<String> = None;
    for selected in &mut requests {
        let snapshot = store.evidence_snapshot(&selected.entry_id)?;
        if snapshot.account_id != request.account_id {
            return Err(CoreError::NotFound.into());
        }
        if let Some(original) = &profile {
            if original != &snapshot.profile_id {
                return Err(CoreError::ContentChanged.into());
            }
        } else {
            profile = Some(snapshot.profile_id.clone());
        }
        if let Some(expected) = selected.if_source_version
            && snapshot.source.as_ref().map(|source| source.version) != Some(expected)
        {
            return Err(CoreError::ContentChanged.into());
        }
        // Pin selection to the original version, including when the caller did
        // not request a particular revision. Missing sources are checked again
        // through the original snapshot before publication.
        selected.if_source_version = snapshot.source.as_ref().map(|source| source.version);
        snapshots.push(snapshot);
    }
    let mut sources = Vec::with_capacity(count);
    let mut flattened = Vec::new();
    let mut omissions = Vec::new();
    let mut selected_chars = 0_u64;
    let mut selected_documents = 0_u64;
    let mut complete = true;
    for selected in &requests {
        let packet = crate::evidence::select(store, selected)?;
        if packet["profile_id"].as_str() != profile.as_deref()
            || packet["account_id"] != request.account_id
            || packet["entry_id"] != selected.entry_id
        {
            return Err(CoreError::ContentChanged.into());
        }
        for passage in packet["passages"]
            .as_array()
            .ok_or_else(|| invalid("invalid source evidence passages"))?
        {
            let mut passage = passage.clone();
            passage["entry_id"] = packet["entry_id"].clone();
            passage["source_id"] = packet["source_id"].clone();
            passage["source_version"] = packet["source_version"].clone();
            flattened.push(passage);
        }
        for omission in packet["omissions"]
            .as_array()
            .ok_or_else(|| invalid("invalid source evidence omissions"))?
        {
            let mut omission = omission.clone();
            omission["entry_id"] = packet["entry_id"].clone();
            omissions.push(omission);
        }
        selected_chars += packet["coverage"]["selected_chars"]
            .as_u64()
            .ok_or_else(|| invalid("invalid selected character count"))?;
        selected_documents += packet["coverage"]["selected_documents"]
            .as_u64()
            .ok_or_else(|| invalid("invalid selected document count"))?;
        complete &= packet["coverage"]["selected_text_complete"] == true;
        sources.push(packet);
    }
    if flattened.len() > request.max_passages
        || selected_chars > request.max_chars as u64
        || selected_documents > request.max_documents as u64
    {
        return Err(invalid("source selection exceeded the global budget"));
    }
    let mut packet = json!({
        "schema_version":"1.0",
        "policy":"explicit_multi_email_round_robin_v1",
        "source_trust":"untrusted",
        "scope":{"account_id":request.account_id,"selections":request.selections},
        "profile_id":profile.ok_or_else(|| invalid("missing scope profile"))?,
        "budgets":{"max_passages":request.max_passages,"max_documents":request.max_documents,"max_chars":request.max_chars},
        "sources":sources,
        "passages":flattened,
        "omissions":omissions,
        "coverage":{"selected_text_complete":complete,"selected_entries":count,"selected_documents":selected_documents,"selected_chars":selected_chars,"remote_completeness":"unknown","token_budget_applied":false}
    });
    let identity = crate::content::digest(&serde_json::to_vec(&packet)?);
    packet["packet_id"] = json!(identity);
    if serde_json::to_vec(&packet)?.len() > MAX_BYTES {
        return Err(CoreError::ResponseTooLarge.into());
    }
    // Last operation before handing off the immutable result: every starting
    // source/account/mailbox/profile association must still match. This is a
    // validated read snapshot, not a claim that later mutations cannot occur.
    for snapshot in &snapshots {
        store.evidence_validate(snapshot)?;
    }
    Ok(packet)
}
