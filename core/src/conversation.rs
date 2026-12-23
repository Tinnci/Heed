//! Read-only, account-scoped conversation membership from cached RFC headers.
use crate::{application::Result, error::CoreError};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub const POLICY: &str = "references_graph_v1";
pub const MAX_ENTRIES: usize = 20_000;
pub const HEADER_BYTES: usize = 16384;
pub const SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
#[derive(Clone, Debug)]
pub struct ConversationEntry {
    pub entry_id: String,
    pub mailbox: String,
    pub internal_date: i64,
    pub sender: String,
    pub subject: String,
    pub rfc_message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references_json: Option<String>,
    pub source_id: Option<String>,
    pub source_version: Option<i64>,
    pub headers: Option<Vec<u8>>,
}
#[derive(Clone, Debug)]
pub struct ConversationSnapshot {
    pub profile_id: String,
    pub account_id: String,
    pub mailbox: Option<String>,
    pub mail_revision: i64,
    pub content_revision: i64,
    pub entries: Vec<ConversationEntry>,
}
pub trait ConversationStore {
    fn conversation_snapshot(
        &self,
        account: Option<&str>,
        mailbox: Option<&str>,
        entry: Option<&str>,
    ) -> Result<ConversationSnapshot>;
    fn conversation_validate(&self, snapshot: &ConversationSnapshot) -> Result<()>;
}
impl ConversationStore for crate::content_ports::SharedContentStore<'_> {
    fn conversation_snapshot(
        &self,
        a: Option<&str>,
        m: Option<&str>,
        e: Option<&str>,
    ) -> Result<ConversationSnapshot> {
        self.0
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?
            .conversation_snapshot(a, m, e)
    }
    fn conversation_validate(&self, s: &ConversationSnapshot) -> Result<()> {
        self.0
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?
            .conversation_validate(s)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    account_id: Option<String>,
    mailbox: Option<String>,
    entry_id: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    if_version: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    profile: String,
    account: String,
    mailbox: Option<String>,
    mail: i64,
    content: i64,
    kind: String,
    anchor: Option<String>,
    offset: usize,
}
#[derive(Clone, Default, Serialize)]
struct Coverage {
    cached_headers: usize,
    missing_headers: usize,
    truncated_headers: usize,
    invalid_headers: usize,
    reference_limits: usize,
    ambiguous_reference_ids: usize,
    remote_completeness: &'static str,
    subject_fallback: bool,
}
struct Member {
    value: Value,
    refs: Vec<String>,
    own: Option<String>,
    state: &'static str,
    limited: bool,
}
struct Group {
    id: String,
    version: String,
    members: Vec<usize>,
    coverage: Coverage,
}
fn invalid(s: &str) -> Box<dyn std::error::Error> {
    CoreError::InvalidArgument(s.into()).into()
}
fn params(value: &Value, detail: bool) -> Result<Params> {
    let p: Params = serde_json::from_value(value.clone())
        .map_err(|_| invalid("invalid conversation parameters"))?;
    for (name, val) in [
        ("account_id", p.account_id.as_deref()),
        ("mailbox", p.mailbox.as_deref()),
        ("entry_id", p.entry_id.as_deref()),
    ] {
        if let Some(v) = val {
            crate::local_application::identifier(v, name, 1024)?;
        }
    }
    if !(1..=100).contains(&p.limit.unwrap_or(if detail { 50 } else { 20 })) {
        return Err(invalid("limit must be 1..100"));
    }
    if detail && p.entry_id.is_none() {
        return Err(invalid("entry_id is required"));
    }
    if !detail && (p.account_id.is_none() || p.entry_id.is_some() || p.if_version.is_some()) {
        return Err(invalid(
            "list requires account_id and does not accept entry_id or if_version",
        ));
    }
    if p.if_version
        .as_ref()
        .is_some_and(|v| v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid("if_version must be a SHA-256 hex value"));
    }
    Ok(p)
}
fn normalized(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches('<').trim_end_matches('>');
    (s.len() <= 998
        && s.contains('@')
        && !s
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>'))
    .then(|| s.to_owned())
}
fn ids(value: &mail_parser::HeaderValue<'_>) -> Vec<String> {
    if let Some(v) = value.as_text_list() {
        v.iter().filter_map(|s| normalized(s)).collect()
    } else {
        value.as_text().and_then(normalized).into_iter().collect()
    }
}
fn member(e: &ConversationEntry) -> Member {
    let mut own = e.rfc_message_id.as_deref().and_then(normalized);
    let mut refs = vec![];
    let mut state = "missing";
    if let Some(raw) = &e.headers {
        if let Some(end) = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| i + 4)
            .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 2))
        {
            if let Some(msg) = mail_parser::MessageParser::default().parse_headers(&raw[..end]) {
                state = "cached";
                refs = ids(msg.references());
                if refs.is_empty() {
                    refs = ids(msg.in_reply_to());
                }
                if own.is_none() {
                    own = msg.message_id().and_then(normalized);
                }
            } else {
                state = "invalid";
            }
        } else {
            state = "truncated";
        }
    } else if e.references_json.is_some() || e.in_reply_to.is_some() {
        // Schema 18 fallback: use thread headers synced directly on mailbox_entries.
        if let Some(raw_refs) = &e.references_json
            && let Ok(parsed_refs) = serde_json::from_str::<Vec<String>>(raw_refs)
        {
            refs = parsed_refs.iter().filter_map(|s| normalized(s)).collect();
        }
        if refs.is_empty()
            && let Some(raw_irt) = &e.in_reply_to
            && let Some(id) = normalized(raw_irt)
        {
            refs.push(id);
        }
        if !refs.is_empty() || e.in_reply_to.is_some() || e.references_json.is_some() {
            state = "cached";
        }
    }
    let limited = refs.len() > 32;
    if limited {
        let first = refs[0].clone();
        refs = refs.split_off(refs.len() - 31);
        refs.insert(0, first);
    }
    let value = json!({"entry_id":e.entry_id,"mailbox":e.mailbox,"internal_date":e.internal_date,"sender":e.sender,"subject":e.subject,"rfc_message_id":own,"source_id":e.source_id,"source_version":e.source_version,"header_state":state});
    Member {
        value,
        refs,
        own,
        state,
        limited,
    }
}
fn find(parent: &mut [usize], mut n: usize) -> usize {
    while parent[n] != n {
        parent[n] = parent[parent[n]];
        n = parent[n];
    }
    n
}
fn join(parent: &mut [usize], a: usize, b: usize) {
    let a = find(parent, a);
    let b = find(parent, b);
    if a != b {
        parent[b] = a;
    }
}
fn graph(s: &ConversationSnapshot) -> (Vec<Member>, Vec<Group>) {
    let members: Vec<_> = s.entries.iter().map(member).collect();
    let mut own_sources: BTreeMap<&str, BTreeSet<Option<&str>>> = BTreeMap::new();
    let mut own_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (m, e) in members.iter().zip(&s.entries) {
        if let Some(id) = m.own.as_deref() {
            own_sources
                .entry(id)
                .or_default()
                .insert(e.source_id.as_deref());
            *own_counts.entry(id).or_default() += 1;
        }
    }
    let ambiguous: BTreeSet<_> = own_sources
        .iter()
        .filter(|(id, src)| own_counts[*id] > 1 && (src.len() != 1 || src.contains(&None)))
        .map(|(id, _)| *id)
        .collect();
    let mut tokens: BTreeMap<String, usize> = BTreeMap::new();
    for m in &members {
        for id in m.own.iter().chain(&m.refs) {
            if !ambiguous.contains(id.as_str()) {
                let next = members.len() + tokens.len();
                tokens.entry(id.clone()).or_insert(next);
            }
        }
    }
    let mut parent: Vec<_> = (0..members.len() + tokens.len()).collect();
    let mut parented = BTreeSet::new();
    for (i, m) in members.iter().enumerate() {
        let refs: Vec<_> = m
            .refs
            .iter()
            .filter(|id| tokens.contains_key(*id))
            .collect();
        for id in m.own.iter().chain(&m.refs) {
            if let Some(n) = tokens.get(id) {
                join(&mut parent, i, *n);
            }
        }
        for id in refs.iter().skip(1) {
            parented.insert((*id).clone());
        }
        if !refs.is_empty()
            && let Some(id) = &m.own
        {
            parented.insert(id.clone());
        }
    }
    let mut components: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..members.len() {
        components.entry(find(&mut parent, i)).or_default().push(i);
    }
    let mut component_tokens: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
    for (token, node) in &tokens {
        component_tokens
            .entry(find(&mut parent, *node))
            .or_default()
            .push(token);
    }
    let mut groups = vec![];
    for (root, mut indexes) in components {
        indexes.sort_by_key(|i| (s.entries[*i].internal_date, &s.entries[*i].entry_id));
        let hint = component_tokens
            .get(&root)
            .and_then(|t| {
                t.iter()
                    .find(|t| !parented.contains(t.as_str()))
                    .or_else(|| t.first())
            })
            .map(|v| format!("rfc:{v}"))
            .unwrap_or_else(|| {
                format!(
                    "entry:{}",
                    indexes
                        .iter()
                        .map(|i| s.entries[*i].entry_id.as_str())
                        .min()
                        .unwrap_or_default()
                )
            });
        let id = crate::content::stable_id(&[POLICY, &s.account_id, &hint]);
        let version = crate::content::digest(
            &serde_json::to_vec(&json!([
                POLICY,
                s.account_id,
                s.mailbox,
                indexes
                    .iter()
                    .map(|i| json!([members[*i].value, members[*i].refs]))
                    .collect::<Vec<_>>()
            ]))
            .unwrap(),
        );
        let mut coverage = Coverage {
            remote_completeness: "unknown",
            ..Default::default()
        };
        let mut seen_ambiguous = BTreeSet::new();
        for i in &indexes {
            let m = &members[*i];
            match m.state {
                "cached" => coverage.cached_headers += 1,
                "missing" => coverage.missing_headers += 1,
                "truncated" => coverage.truncated_headers += 1,
                _ => coverage.invalid_headers += 1,
            };
            coverage.reference_limits += usize::from(m.limited);
            for id in m.own.iter().chain(&m.refs) {
                if ambiguous.contains(id.as_str()) {
                    seen_ambiguous.insert(id);
                }
            }
        }
        coverage.ambiguous_reference_ids = seen_ambiguous.len();
        groups.push(Group {
            id,
            version,
            members: indexes,
            coverage,
        });
    }
    groups.sort_by(|a, b| {
        s.entries[*b.members.last().unwrap()]
            .internal_date
            .cmp(&s.entries[*a.members.last().unwrap()].internal_date)
            .then_with(|| a.id.cmp(&b.id))
    });
    (members, groups)
}
fn offset(p: &Params, s: &ConversationSnapshot, kind: &str, anchor: Option<&str>) -> Result<usize> {
    let Some(v) = &p.cursor else { return Ok(0) };
    if v.len() > 4096 {
        return Err(invalid("cursor too large"));
    }
    let c: Cursor = URL_SAFE_NO_PAD
        .decode(v)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| invalid("invalid conversation cursor"))?;
    if c.profile != s.profile_id
        || c.account != s.account_id
        || c.mailbox != s.mailbox
        || c.mail != s.mail_revision
        || c.content != s.content_revision
        || c.kind != kind
        || c.anchor.as_deref() != anchor
    {
        return Err(CoreError::CursorStale.into());
    }
    Ok(c.offset)
}
fn cursor(
    s: &ConversationSnapshot,
    kind: &str,
    anchor: Option<&str>,
    offset: usize,
    total: usize,
) -> Value {
    if offset >= total {
        return Value::Null;
    }
    json!(
        URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&Cursor {
                profile: s.profile_id.clone(),
                account: s.account_id.clone(),
                mailbox: s.mailbox.clone(),
                mail: s.mail_revision,
                content: s.content_revision,
                kind: kind.into(),
                anchor: anchor.map(String::from),
                offset
            })
            .unwrap()
        )
    )
}
fn envelope(s: &ConversationSnapshot) -> Value {
    json!({"scope":{"account_id":s.account_id,"mailbox":s.mailbox},"profile_id":s.profile_id,"revision":{"mail":s.mail_revision,"content":s.content_revision},"policy":POLICY,"source_trust":"untrusted"})
}
pub fn list(store: &impl ConversationStore, params_value: &Value) -> Result<Value> {
    let p = params(params_value, false)?;
    let s = store.conversation_snapshot(p.account_id.as_deref(), p.mailbox.as_deref(), None)?;
    let start = offset(&p, &s, "list", None)?;
    let (_, groups) = graph(&s);
    if start > groups.len() {
        return Err(CoreError::CursorStale.into());
    }
    let count = p.limit.unwrap_or(20);
    let items:Vec<_>=groups.iter().skip(start).take(count).map(|g|json!({"conversation_id":g.id,"version":g.version,"account_id":s.account_id,"subject":s.entries[g.members[0]].subject,"last_internal_date":s.entries[*g.members.last().unwrap()].internal_date,"member_count":g.members.len(),"mailboxes":g.members.iter().map(|i|s.entries[*i].mailbox.clone()).collect::<BTreeSet<_>>(),"coverage":g.coverage})).collect();
    let mut out = envelope(&s);
    out["items"] = json!(items);
    out["next_cursor"] = cursor(&s, "list", None, start + count, groups.len());
    store.conversation_validate(&s)?;
    Ok(out)
}
pub fn get(store: &impl ConversationStore, params_value: &Value) -> Result<Value> {
    let p = params(params_value, true)?;
    let entry = p.entry_id.as_deref().unwrap();
    let s =
        store.conversation_snapshot(p.account_id.as_deref(), p.mailbox.as_deref(), Some(entry))?;
    let start = offset(&p, &s, "get", Some(entry))?;
    let (members, groups) = graph(&s);
    let g = groups
        .iter()
        .find(|g| g.members.iter().any(|i| s.entries[*i].entry_id == entry))
        .ok_or(CoreError::NotFound)?;
    if p.if_version.as_ref().is_some_and(|v| v != &g.version) {
        return Err(CoreError::ContentChanged.into());
    }
    if start > g.members.len() {
        return Err(CoreError::CursorStale.into());
    }
    let count = p.limit.unwrap_or(50);
    let mut out = envelope(&s);
    for (k,v) in json!({"conversation_id":g.id,"version":g.version,"account_id":s.account_id,"subject":s.entries[g.members[0]].subject,"member_count":g.members.len(),"items":g.members.iter().skip(start).take(count).map(|i|members[*i].value.clone()).collect::<Vec<_>>(),"coverage":g.coverage}).as_object().unwrap(){out[k]=v.clone();}
    out["next_cursor"] = cursor(&s, "get", Some(entry), start + count, g.members.len());
    store.conversation_validate(&s)?;
    Ok(out)
}
