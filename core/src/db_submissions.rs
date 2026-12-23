use super::*;

impl Database {
    pub fn prepare_submission(
        &mut self,
        draft: &SubmitDraft,
        message_id: &str,
        raw_mime: &[u8],
        created_at: i64,
    ) -> Result<SubmissionRecord> {
        if draft.command_id.is_empty()
            || draft.command_id.len() > 128
            || draft.account_id.is_empty()
            || raw_mime.len() > 10 * 1024 * 1024
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid submission size or identity",
            )
            .into());
        }
        let intent = serde_json::to_vec(&(
            &draft.account_id,
            &draft.from,
            &draft.to,
            &draft.subject,
            &draft.body,
        ))?;
        let intent_sha256 = format!("{:x}", Sha256::digest(&intent));
        let mime_sha256 = format!("{:x}", Sha256::digest(raw_mime));
        let tx = self.connection.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT intent_sha256 FROM submissions WHERE command_id = ?1",
                [&draft.command_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing_hash) = existing {
            if existing_hash != intent_sha256 {
                return Err(crate::error::CoreError::IdempotencyConflict.into());
            }
            let record = tx.query_row(
                "SELECT id, command_id, account_id, message_id, mime_sha256, status,
                        sent_copy_status, response_code FROM submissions WHERE command_id = ?1",
                [&draft.command_id],
                submission_from_row,
            )?;
            return Ok(record);
        }
        tx.execute(
            "INSERT INTO accounts(id) VALUES (?1) ON CONFLICT(id) DO NOTHING",
            [&draft.account_id],
        )?;
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO submissions(id, mime_sha256, message_id, status, sent_copy_status,
             command_id, account_id, intent_sha256, created_at)
             VALUES (?1, ?2, ?3, 'prepared', 'not_started', ?4, ?5, ?6, ?7)",
            params![
                id,
                mime_sha256,
                message_id,
                draft.command_id,
                draft.account_id,
                intent_sha256,
                created_at
            ],
        )?;
        tx.execute(
            "INSERT INTO submission_payload(submission_id, envelope_from, recipients_json, raw_mime)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, draft.from, serde_json::to_string(&draft.to)?, raw_mime],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('submission_queued', ?1)",
            [&id],
        )?;
        tx.commit()?;
        Ok(SubmissionRecord {
            id,
            command_id: draft.command_id.clone(),
            account_id: draft.account_id.clone(),
            message_id: message_id.to_owned(),
            mime_sha256,
            status: "prepared".into(),
            sent_copy_status: "not_started".into(),
            response_code: None,
        })
    }

    pub fn get_submission(&self, command_id: &str) -> Result<Option<SubmissionRecord>> {
        Ok(self
            .connection
            .query_row(
                "SELECT id, command_id, account_id, message_id, mime_sha256, status,
                    sent_copy_status, response_code FROM submissions WHERE command_id = ?1",
                [command_id],
                submission_from_row,
            )
            .optional()?)
    }

    pub fn next_submission(&self, account_id: &str) -> Result<Option<StoredSubmission>> {
        let row: Option<(SubmissionRecord, String, String, Vec<u8>)> = self
            .connection
            .query_row(
                "SELECT s.id, s.command_id, s.account_id, s.message_id, s.mime_sha256,
                    s.status, s.sent_copy_status, s.response_code,
                    p.envelope_from, p.recipients_json, p.raw_mime
             FROM submissions s JOIN submission_payload p ON p.submission_id = s.id
             WHERE s.account_id = ?1 AND s.status = 'prepared'
             ORDER BY s.created_at, s.rowid LIMIT 1",
                [account_id],
                |row| {
                    Ok((
                        submission_from_row(row)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(record, envelope_from, recipients_json, raw_mime)| {
            Ok(StoredSubmission {
                record,
                envelope_from,
                recipients: serde_json::from_str(&recipients_json)?,
                raw_mime,
            })
        })
        .transpose()
    }

    pub fn next_sent_copy(&self, account_id: &str) -> Result<Option<StoredSubmission>> {
        self.sent_copy_query(
            "WHERE s.account_id = ?1 AND s.status = 'accepted' AND s.sent_copy_status = 'not_started' ORDER BY s.created_at, s.rowid LIMIT 1",
            account_id,
        )
    }

    pub fn sent_copy_for_command(&self, command_id: &str) -> Result<Option<StoredSubmission>> {
        self.sent_copy_query("WHERE s.command_id = ?1 LIMIT 1", command_id)
    }

    fn sent_copy_query(&self, condition: &str, key: &str) -> Result<Option<StoredSubmission>> {
        let sql = format!(
            "SELECT s.id, s.command_id, s.account_id, s.message_id, s.mime_sha256,
                    s.status, s.sent_copy_status, s.response_code,
                    p.envelope_from, p.recipients_json, p.raw_mime
             FROM submissions s JOIN submission_payload p ON p.submission_id = s.id {condition}"
        );
        let row: Option<(SubmissionRecord, String, String, Vec<u8>)> = self
            .connection
            .query_row(&sql, [key], |row| {
                Ok((
                    submission_from_row(row)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                ))
            })
            .optional()?;
        row.map(|(record, envelope_from, recipients_json, raw_mime)| {
            Ok(StoredSubmission {
                record,
                envelope_from,
                recipients: serde_json::from_str(&recipients_json)?,
                raw_mime,
            })
        })
        .transpose()
    }

    pub fn transition_sent_copy(&mut self, id: &str, expected: &str, status: &str) -> Result<()> {
        if !matches!(
            (expected, status),
            ("not_started", "outcome_unknown")
                | ("not_started", "saved")
                | ("not_started", "conflict")
                | ("outcome_unknown", "saved")
                | ("outcome_unknown", "conflict")
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Sent copy transition",
            )
            .into());
        }
        let tx = self.connection.transaction()?;
        let changed = tx.execute(
            "UPDATE submissions SET sent_copy_status = ?3 WHERE id = ?1 AND status = 'accepted' AND sent_copy_status = ?2",
            params![id, expected, status],
        )?;
        if changed != 1 {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "Sent copy state changed").into(),
            );
        }
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('submission_updated', ?1)",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn transition_submission(
        &mut self,
        id: &str,
        expected: &str,
        status: &str,
        response_code: Option<&str>,
    ) -> Result<()> {
        if !matches!(
            (expected, status),
            ("prepared", "outcome_unknown")
                | ("prepared", "pre_data_failed")
                | ("outcome_unknown", "accepted")
                | ("outcome_unknown", "rejected")
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid submission transition",
            )
            .into());
        }
        let tx = self.connection.transaction()?;
        let changed = tx.execute(
            "UPDATE submissions SET status = ?3, response_code = ?4 WHERE id = ?1 AND status = ?2",
            params![id, expected, status, response_code],
        )?;
        if changed != 1 {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "submission state changed").into(),
            );
        }
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('submission_updated', ?1)",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }
}
