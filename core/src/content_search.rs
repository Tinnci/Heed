//! Content retrieval use case. Cursor policy is shared with ordinary mail search.
use crate::{
    application::{LocalSearchParams, Result, SearchIdentity, SearchPagination, validate_search},
    db::Database,
};
use serde_json::{Value, json};

pub trait ContentSearchStore {
    fn content_search_identity(&self) -> Result<(SearchIdentity, i64)>;
    fn content_hits(&self, input: &LocalSearchParams, offset: usize) -> Result<Vec<Value>>;
    fn content_coverage(&self, account: Option<&str>, mailbox: Option<&str>) -> Result<Value>;
}
pub struct ContentSearchService<'a, S: ContentSearchStore = Database> {
    store: &'a S,
}
impl<'a, S: ContentSearchStore> ContentSearchService<'a, S> {
    pub fn new(store: &'a S) -> Self {
        Self { store }
    }
    pub fn search(&self, input: &LocalSearchParams) -> Result<Value> {
        validate_search(input)?;
        let (identity, content_revision) = self.store.content_search_identity()?;
        let paging = SearchPagination::new(
            input,
            &identity.profile_id,
            Some("content_chunks"),
            json!([identity.revision, content_revision]),
        )?;
        let mut items = self.store.content_hits(input, paging.offset)?;
        let more = items.len() > input.limit;
        items.truncate(input.limit);
        Ok(
            json!({"schema_version":"1.0","source_trust":"untrusted","items":items,
            "page":{"next_cursor":paging.next(more,input.limit)?},
            "meta":{"entry_revision":identity.revision,"content_revision":content_revision,"has_more":more,
                "coverage":self.store.content_coverage(input.account_id.as_deref(),input.mailbox.as_deref())?}}),
        )
    }
}
