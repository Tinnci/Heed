//! SQLite read projections. Application policy and cursors live in application.rs.
use super::{Database, Result, summary_from_row};
use crate::application::{
    LocalSearchParams, MessageContext, ReadMessageParams, ReadService, ReadStore, SearchIdentity,
};
use rusqlite::params;
use serde_json::{Value, json};

pub(super) const SEARCH_FILTERS: &str = r"e.active=1 AND (?2 IS NULL OR m.account_id=?2)
                AND (?3 IS NULL OR m.server_name=?3) AND (?4 IS NULL OR instr(lower(e.sender),lower(?4))>0)
                AND (?5 IS NULL OR e.internal_date>=?5) AND (?6 IS NULL OR e.internal_date<?6)
                AND (?7=0 OR coalesce((SELECT desired_state='seen' FROM operation_outbox o
                    WHERE o.entry_id=e.id AND o.status IN ('pending','in_flight','outcome_unknown')
                    ORDER BY o.queue_sequence DESC LIMIT 1),
                    EXISTS(SELECT 1 FROM json_each(e.flags) WHERE lower(value)=lower('\Seen')))=0)";

impl ReadStore for Database {
    fn search_identity(&self) -> Result<SearchIdentity> {
        Ok(self.connection.query_row(
            "SELECT profile_id,revision FROM search_state WHERE id=1",
            [],
            |r| {
                Ok(SearchIdentity {
                    profile_id: r.get(0)?,
                    revision: r.get(1)?,
                })
            },
        )?)
    }
    fn message(
        &self,
        id: &str,
        offset: usize,
        count: usize,
        version: Option<i64>,
    ) -> Result<Option<MessageContext>> {
        let Some(detail) = self.get_message_chunk(id, offset, count, version)? else {
            return Ok(None);
        };
        let (account_id, mailbox) = self.connection.query_row(
            "SELECT account_id,server_name FROM mailboxes WHERE id=?1",
            [&detail.summary.mailbox_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(Some(MessageContext {
            detail,
            account_id,
            mailbox,
        }))
    }
    /// Coverage concerns locally synchronized entries, never the whole remote mailbox.
    fn index_status(&self, account: Option<&str>, mailbox: Option<&str>) -> Result<Value> {
        let (total, bodies, raw): (i64, i64, i64) = self.connection.query_row(
            "SELECT count(*), coalesce(sum(e.body IS NOT NULL),0),
                    coalesce(sum(EXISTS(SELECT 1 FROM message_content c WHERE c.entry_id=e.id)),0)
             FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id
             WHERE e.active=1 AND (?1 IS NULL OR m.account_id=?1)
               AND (?2 IS NULL OR m.server_name=?2)",
            params![account, mailbox],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let mut statement = self.connection.prepare(
            "SELECT m.account_id, m.server_name, m.scan_in_progress, m.history_cursor_uid,
                    s.phase, s.last_success_at FROM mailboxes m
             LEFT JOIN sync_status s ON s.account_id=m.account_id AND s.mailbox=m.server_name
             WHERE (?1 IS NULL OR m.account_id=?1) AND (?2 IS NULL OR m.server_name=?2)
             ORDER BY m.account_id, m.server_name",
        )?;
        let mailboxes: Vec<Value> = statement.query_map(params![account, mailbox], |r| Ok(json!({
            "account_id": r.get::<_, String>(0)?, "mailbox": r.get::<_, String>(1)?,
            "scan_in_progress": r.get::<_, bool>(2)?, "history_cursor_uid": r.get::<_, i64>(3)?,
            "sync_phase": r.get::<_, Option<String>>(4)?, "last_success_at": r.get::<_, Option<i64>>(5)?
        })))?.collect::<rusqlite::Result<_>>()?;
        Ok(
            json!({"schema_version":"1.0", "source_revision":self.search_identity()?.revision,
            "scope":"locally_synchronized_active_entries", "remote_completeness":"unknown",
            "messages":total, "metadata_indexed":total, "bodies_indexed":bodies,
            "bodies_missing":total-bodies, "raw_cached":raw, "attachments_indexed":false,
            "semantic_indexed":false, "content":self.content_index_status(account,mailbox)?, "mailboxes":mailboxes}),
        )
    }

    fn search_entries(&self, input: &LocalSearchParams, offset: usize) -> Result<Vec<Value>> {
        let trimmed = input.query.trim();
        let has_non_ascii = !trimmed.is_ascii();
        let use_trigram = !trimmed.is_empty()
            && has_non_ascii
            && trimmed
                .split_whitespace()
                .all(|term| term.chars().count() >= 3);
        let lexical = input.mode == "lexical" && !trimmed.is_empty() && !has_non_ascii;
        let ranked = input.mode == "lexical" && (lexical || use_trigram);
        // Literal terms are quoted; mail content and user punctuation never become FTS syntax.
        let query = if lexical || use_trigram {
            crate::application::literal_fts(trimmed)
        } else {
            input.query.clone()
        };
        let (join, condition, ranking, excerpt) = if use_trigram {
            let ranking = if ranked {
                "bm25(entries_fts_trigram,2.0,5.0,1.0)"
            } else {
                "0.0"
            };
            ("JOIN entries_fts_trigram ON entries_fts_trigram.rowid=e.rowid", "entries_fts_trigram MATCH ?1",
             ranking,
             "json_object('field',CASE WHEN instr(highlight(entries_fts_trigram,1,'[[',']]'),'[[')>0 THEN 'subject'
                WHEN instr(highlight(entries_fts_trigram,0,'[[',']]'),'[[')>0 THEN 'sender' ELSE 'body' END,
                'text',CASE WHEN instr(highlight(entries_fts_trigram,1,'[[',']]'),'[[')>0 THEN snippet(entries_fts_trigram,1,'[[',']]',' … ',32)
                WHEN instr(highlight(entries_fts_trigram,0,'[[',']]'),'[[')>0 THEN snippet(entries_fts_trigram,0,'[[',']]',' … ',32)
                ELSE snippet(entries_fts_trigram,2,'[[',']]',' … ',32) END)")
        } else if lexical {
            ("JOIN entries_fts ON entries_fts.rowid=e.rowid", "entries_fts MATCH ?1",
             "bm25(entries_fts,5.0,2.0,1.0)",
             "json_object('field',CASE WHEN instr(highlight(entries_fts,0,'[[',']]'),'[[')>0 THEN 'subject'
                WHEN instr(highlight(entries_fts,1,'[[',']]'),'[[')>0 THEN 'sender' ELSE 'body' END,
                'text',CASE WHEN instr(highlight(entries_fts,0,'[[',']]'),'[[')>0 THEN snippet(entries_fts,0,'[[',']]',' … ',32)
                WHEN instr(highlight(entries_fts,1,'[[',']]'),'[[')>0 THEN snippet(entries_fts,1,'[[',']]',' … ',32)
                ELSE snippet(entries_fts,2,'[[',']]',' … ',32) END)")
        } else {
            ("", "(?1='' OR instr(lower(e.subject),lower(?1))>0 OR instr(lower(e.sender),lower(?1))>0 OR instr(lower(e.body),lower(?1))>0)", "0.0",
             "json_object('field',CASE WHEN ?1='' OR instr(lower(e.subject),lower(?1))>0 THEN 'subject'
                WHEN instr(lower(e.sender),lower(?1))>0 THEN 'sender' ELSE 'body' END,
                'text',CASE WHEN ?1='' OR instr(lower(e.subject),lower(?1))>0 THEN substr(e.subject,1,240)
                WHEN instr(lower(e.sender),lower(?1))>0 THEN substr(e.sender,1,240)
                ELSE substr(e.body,max(1,instr(lower(e.body),lower(?1))-80),240) END)")
        };
        let order_by = if input.sort == "date_desc" {
            "e.internal_date DESC,e.id DESC"
        } else {
            "rank ASC,e.internal_date DESC,e.id DESC"
        };
        let subject_filter = if input.subject.is_some() {
            " AND instr(lower(e.subject),lower(?10))>0"
        } else {
            " AND ?10 IS NULL"
        };
        let sql = format!("SELECT e.id,e.mailbox_id,e.uid,e.internal_date,e.sender,e.subject,e.flags,e.body IS NOT NULL,
                (SELECT desired_state FROM operation_outbox o WHERE o.entry_id=e.id
                 AND o.status IN ('pending','in_flight','outcome_unknown') ORDER BY o.queue_sequence DESC LIMIT 1),
                m.account_id,m.server_name,e.rfc_message_id,{ranking} AS rank,{excerpt}
             FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id {join}
             WHERE {filters}{subject_filter} AND {condition}
             ORDER BY {order_by} LIMIT ?8 OFFSET ?9",filters=SEARCH_FILTERS);
        let mut statement = self.connection.prepare(&sql)?;
        let items: Vec<Value> = statement.query_map(params![query,input.account_id,input.mailbox,
                input.sender,input.since,input.before,input.unread,(input.limit+1) as i64,offset as i64,input.subject], |r| {
            let mut item = json!(summary_from_row(r)?);
            let object = item.as_object_mut().unwrap();
            object.insert("account_id".into(),r.get::<_,String>(9)?.into());
            object.insert("mailbox".into(),r.get::<_,String>(10)?.into());
            object.insert("rfc_message_id".into(),r.get::<_,Option<String>>(11)?.into());
            let rank: f64 = r.get(12)?;
            let sort_date = input.sort == "date_desc";
            object.insert("relevance".into(),json!({"method":if ranked && !sort_date {"bm25"} else {"chronological"},"sort":input.sort,"score":if ranked {Some(-rank)} else {None}}));
            let matched: String = r.get(13)?;
            let mut matched: Value = serde_json::from_str(&matched).expect("SQLite JSON");
            // FTS snippets can be long for an unbroken token; keep the wire bounded.
            let text = matched["text"].as_str().unwrap_or("").chars().take(480).collect::<String>();
            matched["text"] = text.into();
            object.insert("match".into(),matched);
            object.insert("source".into(),json!({"message_id":object["id"],"kind":"normalized_message"}));
            Ok(item)
        })?.collect::<rusqlite::Result<_>>()?;
        Ok(items)
    }
}

// Source-compatible library entry points; every adapter uses the same application policy.
impl Database {
    pub fn search_local(&self, input: &LocalSearchParams) -> Result<Value> {
        ReadService::new(self).search(input)
    }
    pub fn read_message(&self, input: &ReadMessageParams) -> Result<Value> {
        ReadService::new(self).read(input)
    }
    pub fn local_index_status(
        &self,
        account: Option<&str>,
        mailbox: Option<&str>,
    ) -> Result<Value> {
        self.index_status(account, mailbox)
    }
}
