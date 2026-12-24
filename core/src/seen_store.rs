//! Durable scheduling metadata is separate from immutable command receipts.
use super::*;
use crate::seen_service::SeenClaim;

pub(super) fn migrate(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "BEGIN IMMEDIATE;
        ALTER TABLE operation_outbox ADD COLUMN queue_sequence INTEGER NOT NULL DEFAULT 0;
        UPDATE operation_outbox SET queue_sequence=rowid;
        CREATE UNIQUE INDEX operation_queue_sequence ON operation_outbox(queue_sequence);
        CREATE TRIGGER operation_queue_order AFTER INSERT ON operation_outbox
        WHEN new.queue_sequence=0 BEGIN
            UPDATE operation_outbox SET queue_sequence=(SELECT max(queue_sequence)+1 FROM operation_outbox)
            WHERE id=new.id;
        END;
        CREATE TABLE seen_execution_attempts (
            operation_id TEXT PRIMARY KEY REFERENCES operation_outbox(id) ON DELETE CASCADE,
            attempt_count INTEGER NOT NULL CHECK(attempt_count > 0),
            last_attempt_at INTEGER NOT NULL,
            next_retry_at INTEGER NOT NULL,
            last_error_code TEXT CHECK(last_error_code IN
                ('imap_seen_failed','imap_seen_unknown','imap_login_rejected'))
        );
        CREATE TABLE seen_execution_accounts (
            account_id TEXT NOT NULL, mailbox TEXT NOT NULL,
            not_before INTEGER NOT NULL, login_failures INTEGER NOT NULL CHECK(login_failures >= 0),
            PRIMARY KEY(account_id,mailbox)
        );
        CREATE INDEX operation_entry_order ON operation_outbox(entry_id,queue_sequence)
            WHERE status IN ('pending','in_flight','outcome_unknown');
        UPDATE search_state SET revision=revision+1 WHERE id=1;
        UPDATE priority_state SET revision=revision+1 WHERE id=1;
        PRAGMA user_version=11; COMMIT;",
    )?;
    Ok(())
}

// Same-entry FIFO includes in-flight/uncertain predecessors. An older operation
// on another entry has no ordering relation to this one.
const ELIGIBLE: &str = "FROM operation_outbox o
    JOIN mailbox_entries e ON e.id=o.entry_id
    JOIN mailboxes m ON m.id=e.mailbox_id
    LEFT JOIN seen_execution_attempts a ON a.operation_id=o.id
    LEFT JOIN seen_execution_accounts s ON s.account_id=m.account_id AND s.mailbox=m.server_name
    WHERE m.account_id=?1 AND m.server_name=?2
    AND o.status IN ('pending','outcome_unknown')
    AND NOT EXISTS (SELECT 1 FROM operation_outbox p WHERE p.entry_id=o.entry_id
        AND p.status IN ('pending','in_flight','outcome_unknown')
        AND p.queue_sequence<o.queue_sequence)";

impl Database {
    pub fn claim_seen_execution(
        &mut self,
        account: &str,
        mailbox: &str,
        now: i64,
    ) -> Result<Option<SeenClaim>> {
        let tx = self.connection.transaction()?;
        let sql = format!(
            "SELECT o.id,o.command_id,o.entry_id,o.desired_state,o.status,
            coalesce(a.attempt_count,0) {ELIGIBLE}
            AND coalesce(a.next_retry_at,0)<=?3 AND coalesce(s.not_before,0)<=?3
            ORDER BY coalesce(a.last_attempt_at,0),o.queue_sequence LIMIT 1"
        );
        let candidate = tx
            .query_row(&sql, params![account, mailbox, now], |row| {
                Ok((
                    SetSeenOperation {
                        id: row.get(0)?,
                        command_id: row.get(1)?,
                        entry_id: row.get(2)?,
                        desired_seen: row.get::<_, String>(3)? == "seen",
                        status: row.get(4)?,
                    },
                    row.get::<_, i64>(5)?,
                ))
            })
            .optional()?;
        let Some((operation, attempts)) = candidate else {
            return Ok(None);
        };
        let retry_seconds = (10_i64 << attempts.clamp(0, 5)).min(300);
        tx.execute("INSERT INTO seen_execution_attempts(operation_id,attempt_count,last_attempt_at,next_retry_at)
            VALUES (?1,1,?2,?3) ON CONFLICT(operation_id) DO UPDATE SET
            attempt_count=min(attempt_count+1,1000000),last_attempt_at=excluded.last_attempt_at,
            next_retry_at=excluded.next_retry_at",params![operation.id,now,now.saturating_add(retry_seconds)])?;
        tx.commit()?;
        let reference = self.remote_entry_ref(&operation.entry_id, account)?;
        Ok(Some(SeenClaim {
            operation,
            reference,
            retry_seconds,
        }))
    }

    pub fn record_seen_execution(
        &mut self,
        account: &str,
        mailbox: &str,
        claim: &SeenClaim,
        now: i64,
        error: Option<&str>,
    ) -> Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute("UPDATE seen_execution_attempts SET last_error_code=?2,next_retry_at=?3 WHERE operation_id=?1",
            params![claim.operation.id,error,now.saturating_add(claim.retry_seconds)])?;
        if error == Some("imap_login_rejected") {
            let failures: i64 = tx
                .query_row(
                    "SELECT login_failures FROM seen_execution_accounts
                WHERE account_id=?1 AND mailbox=?2",
                    params![account, mailbox],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            let delay = (30_i64 << failures.clamp(0, 4)).min(300);
            tx.execute(
                "INSERT INTO seen_execution_accounts(account_id,mailbox,not_before,login_failures)
                VALUES (?1,?2,?3,1) ON CONFLICT(account_id,mailbox) DO UPDATE SET
                not_before=excluded.not_before,login_failures=min(login_failures+1,1000000)",
                params![account, mailbox, now.saturating_add(delay)],
            )?;
        } else if error.is_none() || error == Some("imap_seen_unknown") {
            tx.execute(
                "DELETE FROM seen_execution_accounts WHERE account_id=?1 AND mailbox=?2",
                params![account, mailbox],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Earliest eligible remote attempt. Pending jobs on the same entry cannot
    /// bypass an uncertain predecessor, including after a process restart.
    pub fn next_seen_execution_at(&self, account: &str, mailbox: &str) -> Result<Option<i64>> {
        let sql = format!(
            "SELECT min(max(coalesce(a.next_retry_at,0),coalesce(s.not_before,0))) {ELIGIBLE}"
        );
        Ok(self
            .connection
            .query_row(&sql, params![account, mailbox], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn queue_order_survives_clock_rollback_and_vacuum_for_execution_and_projection() {
        let mut db = Database::in_memory().unwrap();
        let fixture:FixtureSnapshot=serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,
            "uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"a@test.invalid","subject":"clock"}]})).unwrap();
        db.sync_snapshot(&fixture).unwrap();
        let entry = db.list_messages(None, 1).unwrap().items[0].id.clone();
        let first = db
            .queue_set_seen("before-clock-rollback", &entry, true, 1000)
            .unwrap();
        let second = db
            .queue_set_seen("after-clock-rollback", &entry, false, 900)
            .unwrap();
        db.connection.execute_batch("VACUUM").unwrap();
        let mut db = Database::from_connection(db.connection).unwrap();
        assert_eq!(
            db.get_entry_operation(&entry).unwrap().unwrap().id,
            second.id
        );
        assert!(
            !db.get_message(&entry)
                .unwrap()
                .unwrap()
                .summary
                .flags
                .contains(&"\\Seen".to_owned())
        );
        assert!(
            !db.list_messages(None, 1).unwrap().items[0]
                .flags
                .contains(&"\\Seen".to_owned())
        );
        let claim = db.claim_seen_execution("a", "INBOX", 100).unwrap().unwrap();
        assert_eq!(claim.operation.id, first.id);
        assert!(
            db.claim_seen_execution("a", "INBOX", 100)
                .unwrap()
                .is_none()
        );
        db.finish_set_seen(
            &first,
            "remote_confirmed",
            claim.reference.as_ref(),
            Some(&["\\Seen".into()]),
        )
        .unwrap();
        assert!(
            !db.get_message(&entry)
                .unwrap()
                .unwrap()
                .summary
                .flags
                .contains(&"\\Seen".to_owned())
        );
        assert!(
            !db.search("clock", 10).unwrap()[0]
                .flags
                .contains(&"\\Seen".to_owned())
        );
        assert!(
            !db.list_priority(None, 10, 100).unwrap().items[0]
                .message
                .flags
                .contains(&"\\Seen".to_owned())
        );
        let filtered = crate::application::ReadService::new(&db)
            .dispatch("search_local", &json!({"query":"clock","unread":true}))
            .unwrap();
        assert_eq!(filtered["items"].as_array().unwrap().len(), 1);
        assert_eq!(filtered["items"][0]["flags"], json!([]));
        assert_eq!(
            db.claim_seen_execution("a", "INBOX", 100)
                .unwrap()
                .unwrap()
                .operation
                .id,
            second.id
        );
    }

    #[test]
    fn schema_ten_migration_preserves_receipts_unknown_state_and_fifo() {
        let mut db = Database::in_memory().unwrap();
        let fixture:FixtureSnapshot=serde_json::from_value(json!({"account_id":"a","mailbox":"INBOX","uidvalidity":1,
            "uidnext":2,"complete":true,"entries":[{"uid":1,"internal_date":1,"sender":"a@test.invalid","subject":"legacy"}]})).unwrap();
        db.sync_snapshot(&fixture).unwrap();
        let entry = db.list_messages(None, 1).unwrap().items[0].id.clone();
        let first = db.queue_set_seen("old-first", &entry, true, 100).unwrap();
        let second = db.queue_set_seen("old-second", &entry, false, 100).unwrap();
        db.begin_set_seen_store(&first).unwrap();
        db.finish_set_seen(&first, "outcome_unknown", None, None)
            .unwrap();
        let changes = db.changes_after(0, 100).unwrap();
        db.connection
            .execute_batch(
                "DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts;
            DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order;
            DROP INDEX operation_queue_sequence; ALTER TABLE operation_outbox DROP COLUMN queue_sequence;
            PRAGMA user_version=10;",
            )
            .unwrap();
        let mut db = Database::from_connection(db.connection).unwrap();
        assert_eq!(
            db.connection
                .pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))
                .unwrap(),
            19
        );
        assert_eq!(
            serde_json::to_value(db.changes_after(0, 100).unwrap()).unwrap(),
            serde_json::to_value(changes).unwrap()
        );
        assert_eq!(db.get_operation("old-first").unwrap().unwrap().id, first.id);
        assert_eq!(
            db.get_operation("old-second").unwrap().unwrap().id,
            second.id
        );
        let claim = db
            .claim_seen_execution("a", "INBOX", 1000)
            .unwrap()
            .unwrap();
        assert_eq!(claim.operation.id, first.id);
        assert_eq!(claim.operation.status, "outcome_unknown");
        assert!(
            db.claim_seen_execution("a", "INBOX", 1000)
                .unwrap()
                .is_none(),
            "later same-entry intent must wait"
        );
        assert_eq!(db.next_seen_execution_at("a", "INBOX").unwrap(), Some(1010));
        // Reopening preserves the reservation; it does not reset retry deadlines.
        let db = Database::from_connection(db.connection).unwrap();
        assert_eq!(db.next_seen_execution_at("a", "INBOX").unwrap(), Some(1010));
    }
}
