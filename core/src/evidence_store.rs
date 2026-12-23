//! Short, source-fenced SQLite operations for the evidence application service.
use super::Database;
use crate::{application::Result, error::CoreError, evidence::*};
use rusqlite::{OptionalExtension, params};

impl EvidenceStore for Database {
    fn evidence_snapshot(&self, entry: &str) -> Result<EvidenceSnapshot> {
        let mut snapshot=self.connection.query_row(
            "SELECT st.profile_id,m.account_id,m.server_name,s.source_id,s.revision,src.parser_version
             FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id CROSS JOIN search_state st
             LEFT JOIN entry_sources s ON s.entry_id=e.id LEFT JOIN mime_sources src ON src.id=s.source_id
             WHERE e.id=?1 AND e.active=1 AND st.id=1",[entry],|r| {
                let source_id:Option<String>=r.get(3)?;
                Ok(EvidenceSnapshot {profile_id:r.get(0)?,entry_id:entry.into(),account_id:r.get(1)?,mailbox:r.get(2)?,
                    source:source_id.map(|id|Ok::<_,rusqlite::Error>(EvidenceSource {id,version:r.get(4)?,parser_version:r.get(5)?})).transpose()?,
                    documents:vec![],attachments:vec![],coverage:serde_json::Value::Null})
             }).optional()?.ok_or(CoreError::NotFound)?;
        if snapshot.account_id.len() > 1024 || snapshot.mailbox.len() > 1024 {
            return Err(CoreError::ResponseTooLarge.into());
        }
        snapshot.coverage = if let Some(source) = &snapshot.source {
            self.extraction_coverage(&source.id, source.parser_version)?
        } else {
            serde_json::json!({"state":"not_cached","freshness":"missing","scope":"cached_source","remote_completeness":"unknown"})
        };
        if let Some(source) = &snapshot.source {
            let mut stmt=self.connection.prepare("SELECT id,part_key,kind,length(text),total_chars,truncated,page_number,section_label FROM documents WHERE source_id=?1 AND parser_version=?2 ORDER BY part_key,page_number,id LIMIT 512")?;
            snapshot.documents = stmt
                .query_map(params![source.id, source.parser_version], |r| {
                    Ok(EvidenceDocument {
                        id: r.get(0)?,
                        part_key: r.get(1)?,
                        kind: r.get(2)?,
                        indexed_chars: r.get::<_, u32>(3)? as usize,
                        total_chars: r.get::<_, u32>(4)? as usize,
                        truncated: r.get(5)?,
                        page_number: r.get(6)?,
                        section_label: r.get(7)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut stmt=self.connection.prepare("SELECT a.id,a.part_key,p.extraction FROM attachments a JOIN mime_parts p ON p.source_id=a.source_id AND p.parser_version=a.parser_version AND p.part_key=a.part_key WHERE a.source_id=?1 AND a.parser_version=?2 ORDER BY a.part_key,a.id LIMIT 512")?;
            snapshot.attachments = stmt
                .query_map(params![source.id, source.parser_version], |r| {
                    Ok(EvidenceAttachment {
                        id: r.get(0)?,
                        part_key: r.get(1)?,
                        extraction: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(snapshot)
    }
    fn evidence_span(
        &self,
        snapshot: &EvidenceSnapshot,
        doc: &EvidenceDocument,
        start: usize,
        count: usize,
    ) -> Result<String> {
        self.evidence_validate(snapshot)?;
        let source = snapshot.source.as_ref().ok_or(CoreError::ContentChanged)?;
        if count == 0
            || count > PASSAGE_CHARS
            || start
                .checked_add(count)
                .is_none_or(|end| end > doc.indexed_chars)
        {
            return Err(CoreError::InvalidArgument("invalid evidence span".into()).into());
        }
        self.connection.query_row("SELECT substr(text,?4+1,?5) FROM documents WHERE id=?1 AND source_id=?2 AND parser_version=?3",params![doc.id,source.id,source.parser_version,start as i64,count as i64],|r|r.get(0)).optional()?.ok_or_else(||CoreError::ContentChanged.into())
    }
    fn evidence_validate(&self, snapshot: &EvidenceSnapshot) -> Result<()> {
        // Revalidate entry association, profile/account scope and current parser projection.
        let current: bool = if let Some(source) = &snapshot.source {
            self.connection.query_row("SELECT EXISTS(SELECT 1 FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id CROSS JOIN search_state st JOIN entry_sources s ON s.entry_id=e.id JOIN mime_sources src ON src.id=s.source_id WHERE e.id=?1 AND e.active=1 AND m.account_id=?2 AND m.server_name=?3 AND st.id=1 AND st.profile_id=?4 AND s.source_id=?5 AND s.revision=?6 AND src.parser_version=?7)",params![snapshot.entry_id,snapshot.account_id,snapshot.mailbox,snapshot.profile_id,source.id,source.version,source.parser_version],|r|r.get(0))?
        } else {
            self.connection.query_row("SELECT EXISTS(SELECT 1 FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id CROSS JOIN search_state st WHERE e.id=?1 AND e.active=1 AND m.account_id=?2 AND m.server_name=?3 AND st.id=1 AND st.profile_id=?4 AND NOT EXISTS(SELECT 1 FROM entry_sources s WHERE s.entry_id=e.id))",params![snapshot.entry_id,snapshot.account_id,snapshot.mailbox,snapshot.profile_id],|r|r.get(0))?
        };
        if !current {
            return Err(CoreError::ContentChanged.into());
        }
        Ok(())
    }
}
