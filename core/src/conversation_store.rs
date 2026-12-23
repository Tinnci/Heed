//! Bounded cached-header snapshot; all graph work runs outside the store lock.
use super::Database;
use crate::{application::Result, conversation::*, error::CoreError};
use rusqlite::{OptionalExtension, params};
impl ConversationStore for Database {
    fn conversation_snapshot(
        &self,
        account: Option<&str>,
        mailbox: Option<&str>,
        entry: Option<&str>,
    ) -> Result<ConversationSnapshot> {
        let timer = crate::runtime_metrics::Timer::track("conversation_snapshot");
        let account = if let Some(entry) = entry {
            let found:Option<String>=self.connection.query_row("SELECT m.account_id FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id WHERE e.id=?1 AND e.active=1 AND (?2 IS NULL OR m.server_name=?2)",params![entry,mailbox],|r|r.get(0)).optional()?;
            let found = found.ok_or(CoreError::NotFound)?;
            if account.is_some_and(|a| a != found) {
                return Err(CoreError::NotFound.into());
            }
            found
        } else {
            account
                .ok_or_else(|| CoreError::InvalidArgument("account_id required".into()))?
                .to_owned()
        };
        let (profile_id,mail_revision,content_revision)=self.connection.query_row("SELECT s.profile_id,s.revision,c.revision FROM search_state s CROSS JOIN content_index_state c WHERE s.id=1 AND c.id=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        // Read metadata first and reject oversized scopes before touching MIME BLOBs.
        let mut stmt=self.connection.prepare("SELECT substr(e.id,1,1025),substr(m.server_name,1,1025),e.internal_date,substr(e.sender,1,16385),substr(e.subject,1,16385),substr(e.rfc_message_id,1,16385),substr(e.in_reply_to,1,16385),substr(e.references_json,1,16385),s.source_id,s.revision FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id LEFT JOIN entry_sources s ON s.entry_id=e.id WHERE e.active=1 AND m.account_id=?1 AND (?2 IS NULL OR m.server_name=?2) ORDER BY e.id LIMIT ?3")?;
        let rows = stmt.query_map(params![account, mailbox, (MAX_ENTRIES + 1) as i64], |r| {
            Ok(ConversationEntry {
                entry_id: r.get(0)?,
                mailbox: r.get(1)?,
                internal_date: r.get(2)?,
                sender: r.get(3)?,
                subject: r.get(4)?,
                rfc_message_id: r.get(5)?,
                in_reply_to: r.get(6)?,
                references_json: r.get(7)?,
                source_id: r.get(8)?,
                source_version: r.get(9)?,
                headers: None,
            })
        })?;
        let mut entries = vec![];
        let mut bytes = 0usize;
        for row in rows {
            let e = row?;
            // Prefix limits bound even hostile metadata allocation; never silently truncate.
            if e.entry_id.chars().count() > 1024
                || e.mailbox.chars().count() > 1024
                || e.sender.chars().count() > 16384
                || e.subject.chars().count() > 16384
                || e.rfc_message_id
                    .as_ref()
                    .is_some_and(|s| s.chars().count() > 16384)
                || e.in_reply_to
                    .as_ref()
                    .is_some_and(|s| s.chars().count() > 16384)
                || e.references_json
                    .as_ref()
                    .is_some_and(|s| s.chars().count() > 16384)
            {
                return Err(CoreError::SearchBudgetExceeded.into());
            }
            bytes = bytes.saturating_add(
                e.entry_id.len()
                    + e.mailbox.len()
                    + e.sender.len()
                    + e.subject.len()
                    + e.rfc_message_id.as_ref().map_or(0, String::len)
                    + e.in_reply_to.as_ref().map_or(0, String::len)
                    + e.references_json.as_ref().map_or(0, String::len),
            );
            entries.push(e);
            if entries.len() > MAX_ENTRIES || bytes > SNAPSHOT_BYTES {
                return Err(CoreError::SearchBudgetExceeded.into());
            }
        }
        let mut cached = std::collections::BTreeMap::<String, Option<Vec<u8>>>::new();
        for e in &mut entries {
            if let Some(source) = &e.source_id {
                if !cached.contains_key(source) {
                    let raw: Option<Vec<u8>> = self
                        .connection
                        .query_row(
                            "SELECT substr(raw_mime,1,?2) FROM mime_sources WHERE id=?1",
                            params![source, HEADER_BYTES as i64],
                            |r| r.get(0),
                        )
                        .optional()?
                        .flatten();
                    cached.insert(source.clone(), raw);
                }
                e.headers = cached[source].clone();
                bytes = bytes.saturating_add(e.headers.as_ref().map_or(0, Vec::len));
                if bytes > SNAPSHOT_BYTES {
                    return Err(CoreError::SearchBudgetExceeded.into());
                }
            }
        }
        let snapshot = ConversationSnapshot {
            profile_id,
            account_id: account,
            mailbox: mailbox.map(String::from),
            mail_revision,
            content_revision,
            entries,
        };
        self.conversation_validate(&snapshot)?;
        timer.finish(crate::runtime_metrics::Outcome::Ok);
        Ok(snapshot)
    }
    fn conversation_validate(&self, s: &ConversationSnapshot) -> Result<()> {
        let matches:bool=self.connection.query_row("SELECT EXISTS(SELECT 1 FROM search_state st CROSS JOIN content_index_state c WHERE st.id=1 AND c.id=1 AND st.profile_id=?1 AND st.revision=?2 AND c.revision=?3)",params![s.profile_id,s.mail_revision,s.content_revision],|r|r.get(0))?;
        if !matches {
            return Err(CoreError::ContentChanged.into());
        }
        Ok(())
    }
}
