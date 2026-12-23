use super::*;

impl Database {
    pub fn rebuild_priority_scores(&mut self, now: i64) -> Result<i64> {
        let tx = self.connection.transaction()?;
        let (revision, built_revision, built_at): (i64, i64, i64) = tx.query_row(
            "SELECT revision, built_revision, built_at FROM priority_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let stale_count: i64 = tx.query_row(
            "SELECT count(*) FROM mailbox_entries e LEFT JOIN priority_scores s ON s.entry_id = e.id
             WHERE e.active = 1 AND (s.entry_id IS NULL OR s.model_version <> ?1
             OR s.feature_version <> ?2 OR s.source_revision <> ?3)",
            params![priority::MODEL_VERSION, priority::FEATURE_VERSION, revision],
            |row| row.get(0),
        )?;
        if built_revision == revision
            && stale_count == 0
            && now >= built_at
            && now.saturating_sub(built_at) < 3600
        {
            return Ok(revision);
        }

        let senders: HashMap<String, String> = {
            let mut statement = tx.prepare("SELECT id, sender FROM mailbox_entries")?;
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|(id, sender)| (id, priority::sender_key(&sender)))
                .collect()
        };
        let events: Vec<(String, String)> = {
            let mut statement =
                tx.prepare("SELECT entry_id, kind FROM interaction_events ORDER BY sequence ASC")?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut opened = HashSet::new();
        let mut feedback: HashMap<String, i8> = HashMap::new();
        for (entry_id, kind) in events {
            match kind.as_str() {
                "opened" => {
                    opened.insert(entry_id);
                }
                "priority_up" => {
                    feedback.insert(entry_id, 1);
                }
                "priority_down" => {
                    feedback.insert(entry_id, -1);
                }
                _ => {}
            }
        }
        let mut stats: HashMap<String, SenderStats> = HashMap::new();
        for id in &opened {
            if let Some(key) = senders.get(id)
                && !key.is_empty()
            {
                stats.entry(key.clone()).or_default().opened += 1;
            }
        }
        for (id, direction) in &feedback {
            if let Some(key) = senders.get(id) {
                if key.is_empty() {
                    continue;
                }
                let sender = stats.entry(key.clone()).or_default();
                if *direction > 0 {
                    sender.positive += 1;
                } else {
                    sender.negative += 1;
                }
            }
        }
        let entries: Vec<(String, i64, String, String, Option<String>)> = {
            let mut statement = tx.prepare(
                "SELECT e.id, e.internal_date, e.sender, e.flags,
                 (SELECT desired_state FROM operation_outbox o WHERE o.entry_id = e.id
                  AND o.status IN ('pending', 'in_flight', 'outcome_unknown')
                  ORDER BY o.queue_sequence DESC LIMIT 1)
                 FROM mailbox_entries e WHERE e.active = 1",
            )?;
            statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?
        };
        tx.execute("DELETE FROM priority_scores", [])?;
        for (id, internal_date, sender, flags_json, pending) in entries {
            let flags: Vec<String> = serde_json::from_str(&flags_json)?;
            let seen = match pending.as_deref() {
                Some("seen") => true,
                Some("unseen") => false,
                _ => flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Seen")),
            };
            let key = priority::sender_key(&sender);
            let sender_stats = stats.get(&key);
            let age_days = if internal_date <= 0 || internal_date > now.saturating_add(86_400) {
                None
            } else {
                Some((now.saturating_sub(internal_date) / 86_400).min(i64::from(u32::MAX)) as u32)
            };
            let features = PriorityFeatures {
                unread: !seen,
                age_days,
                sender_opened_messages: sender_stats.map_or(0, |value| value.opened),
                sender_positive_messages: sender_stats.map_or(0, |value| value.positive),
                sender_negative_messages: sender_stats.map_or(0, |value| value.negative),
                direct_feedback: feedback.get(&id).copied().unwrap_or(0),
            };
            let result = priority::score(&features);
            tx.execute(
                "INSERT INTO priority_scores(entry_id, feature_version, model_version, score,
                 features_json, reasons_json, source_revision)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    result.feature_version,
                    result.model_version,
                    result.score,
                    serde_json::to_string(&features)?,
                    serde_json::to_string(&result.reasons)?,
                    revision
                ],
            )?;
        }
        tx.execute(
            "UPDATE priority_state SET built_revision = ?1, built_at = ?2 WHERE id = 1",
            params![revision, now],
        )?;
        tx.execute(
            "INSERT INTO change_log(kind, entity_id) VALUES ('priority_rebuilt', 'global')",
            [],
        )?;
        tx.commit()?;
        Ok(revision)
    }

    pub fn list_priority(
        &mut self,
        cursor: Option<&str>,
        limit: usize,
        now: i64,
    ) -> Result<PriorityPage> {
        let revision = match self.rebuild_priority_scores(now) {
            Ok(value) => value,
            Err(_) => return self.priority_fallback(cursor, limit),
        };
        let decoded = match cursor {
            Some(value) => {
                let value = value
                    .strip_prefix("p:")
                    .ok_or(crate::error::CoreError::CursorStale)?;
                let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| {
                    crate::error::CoreError::InvalidArgument("invalid cursor encoding".into())
                })?;
                let cursor: PriorityCursor = serde_json::from_slice(&bytes).map_err(|_| {
                    crate::error::CoreError::InvalidArgument("invalid cursor structure".into())
                })?;
                if cursor.version != 1 || cursor.source_revision != revision {
                    return Err(crate::error::CoreError::CursorStale.into());
                }
                Some(cursor)
            }
            None => None,
        };
        let limit = limit.clamp(1, 100);
        let mut statement = match self.connection.prepare(
            "SELECT e.id, e.mailbox_id, e.uid, e.internal_date, e.sender, e.subject,
                    e.flags, e.body IS NOT NULL,
                    (SELECT desired_state FROM operation_outbox o WHERE o.entry_id = e.id
                     AND o.status IN ('pending', 'in_flight', 'outcome_unknown')
                     ORDER BY o.queue_sequence DESC LIMIT 1),
                    s.score, s.reasons_json, s.feature_version, s.model_version
             FROM mailbox_entries e JOIN priority_scores s ON s.entry_id = e.id
             WHERE e.active = 1 AND
               (?1 IS NULL OR s.score < ?1 OR
                (s.score = ?1 AND e.internal_date < ?2) OR
                (s.score = ?1 AND e.internal_date = ?2 AND e.id < ?3))
             ORDER BY s.score DESC, e.internal_date DESC, e.id DESC LIMIT ?4",
        ) {
            Ok(value) => value,
            Err(_) => return self.priority_fallback(cursor, limit),
        };
        let loaded: rusqlite::Result<Vec<PriorityItem>> = statement
            .query_map(
                params![
                    decoded.as_ref().map(|value| value.score),
                    decoded.as_ref().map(|value| value.internal_date),
                    decoded.as_ref().map(|value| value.id.as_str()),
                    (limit + 1) as i64
                ],
                |row| {
                    let reasons_json: String = row.get(10)?;
                    let reasons = serde_json::from_str(&reasons_json).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            10,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                    Ok(PriorityItem {
                        message: summary_from_row(row)?,
                        priority: Some(PriorityScore {
                            score: row.get(9)?,
                            reasons,
                            feature_version: row.get(11)?,
                            model_version: row.get(12)?,
                        }),
                    })
                },
            )
            .and_then(|rows| rows.collect());
        let mut items = match loaded {
            Ok(value) => value,
            Err(_) => return self.priority_fallback(cursor, limit),
        };
        let has_more = items.len() > limit;
        items.truncate(limit);
        let next_cursor = if has_more {
            items.last().and_then(|item| {
                item.priority.as_ref().map(|score| {
                    format!(
                        "p:{}",
                        URL_SAFE_NO_PAD.encode(
                            serde_json::to_vec(&PriorityCursor {
                                version: 1,
                                source_revision: revision,
                                score: score.score,
                                internal_date: item.message.internal_date,
                                id: item.message.id.clone(),
                            })
                            .expect("priority cursor serialization"),
                        )
                    )
                })
            })
        } else {
            None
        };
        Ok(PriorityPage {
            items,
            next_cursor,
            mode: "priority".into(),
            source_revision: revision,
            fallback_reason: None,
        })
    }

    fn priority_fallback(&self, cursor: Option<&str>, limit: usize) -> Result<PriorityPage> {
        let chronological_cursor = match cursor {
            Some(value) => Some(
                value
                    .strip_prefix("c:")
                    .ok_or(crate::error::CoreError::CursorStale)?,
            ),
            None => None,
        };
        let chronological = self.list_messages(chronological_cursor, limit)?;
        Ok(PriorityPage {
            items: chronological
                .items
                .into_iter()
                .map(|message| PriorityItem {
                    message,
                    priority: None,
                })
                .collect(),
            next_cursor: chronological.next_cursor.map(|value| format!("c:{value}")),
            mode: "chronological_fallback".into(),
            source_revision: -1,
            fallback_reason: Some("scoring_unavailable".into()),
        })
    }
}
