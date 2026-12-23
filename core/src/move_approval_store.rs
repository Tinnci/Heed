use super::{Database, Result};
use crate::approval::{self, ApprovalAction, ApprovalToken};
use crate::imap_source::MoveStrategy;
use crate::move_service::MoveState;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveJobRecord {
    pub job_id: String,
    pub account_id: String,
    pub source_entry_id: String,
    pub dest_mailbox: String,
    pub strategy: String,
    pub state: MoveState,
    pub created_at: i64,
    pub updated_at: i64,
}

pub(super) fn migrate(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS approval_tokens (
            approval_id TEXT PRIMARY KEY,
            action TEXT NOT NULL,
            account_id TEXT NOT NULL,
            target_digest TEXT NOT NULL,
            issued_by TEXT NOT NULL,
            expires_at INTEGER NOT NULL,
            consumed_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS move_jobs (
            job_id TEXT PRIMARY KEY,
            account_id TEXT NOT NULL,
            source_entry_id TEXT NOT NULL,
            dest_mailbox TEXT NOT NULL,
            strategy TEXT NOT NULL,
            state_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS move_jobs_account_updated
            ON move_jobs (account_id, updated_at);
        PRAGMA user_version = 17;
        COMMIT;",
    )?;
    Ok(())
}

impl Database {
    /// Validates and atomically consumes a single-use Tier 2 approval token.
    pub fn consume_approval_token(
        &mut self,
        token: &ApprovalToken,
        expected_action: ApprovalAction,
        expected_account: &str,
        expected_digest: &str,
        now_unix_seconds: i64,
    ) -> Result<()> {
        approval::validate_approval(
            token,
            expected_action,
            expected_account,
            expected_digest,
            now_unix_seconds,
        )
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("approval token rejected: {error:?}"),
            )
        })?;
        let action = serde_json::to_string(&token.action)?;
        let issued_by = serde_json::to_string(&token.issued_by)?;
        let tx = self.connection.transaction()?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO approval_tokens (
                approval_id, action, account_id, target_digest, issued_by, expires_at, consumed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                token.approval_id,
                action,
                token.account_id,
                token.target_digest,
                issued_by,
                token.expires_at,
                now_unix_seconds,
            ],
        )?;
        if inserted != 1 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "approval token already consumed",
            )
            .into());
        }
        tx.commit()?;
        Ok(())
    }

    pub fn insert_move_job(
        &mut self,
        job_id: &str,
        account_id: &str,
        source_entry_id: &str,
        dest_mailbox: &str,
        strategy: MoveStrategy,
        now_unix_seconds: i64,
    ) -> Result<MoveJobRecord> {
        let strategy_json = serde_json::to_string(&strategy)?;
        let state = MoveState::Queued;
        let state_json = serde_json::to_string(&state)?;
        self.connection.execute(
            "INSERT INTO move_jobs (
                job_id, account_id, source_entry_id, dest_mailbox,
                strategy, state_json, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                job_id,
                account_id,
                source_entry_id,
                dest_mailbox,
                strategy_json,
                state_json,
                now_unix_seconds,
            ],
        )?;
        Ok(MoveJobRecord {
            job_id: job_id.to_owned(),
            account_id: account_id.to_owned(),
            source_entry_id: source_entry_id.to_owned(),
            dest_mailbox: dest_mailbox.to_owned(),
            strategy: strategy_json,
            state,
            created_at: now_unix_seconds,
            updated_at: now_unix_seconds,
        })
    }

    pub fn get_move_job(&self, job_id: &str) -> Result<Option<MoveJobRecord>> {
        let row = self
            .connection
            .query_row(
                "SELECT job_id, account_id, source_entry_id, dest_mailbox,
                        strategy, state_json, created_at, updated_at
                 FROM move_jobs WHERE job_id = ?1",
                [job_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((
                job_id,
                account_id,
                source_entry_id,
                dest_mailbox,
                strategy,
                state_json,
                created_at,
                updated_at,
            )) => Ok(Some(MoveJobRecord {
                job_id,
                account_id,
                source_entry_id,
                dest_mailbox,
                strategy,
                state: serde_json::from_str(&state_json)?,
                created_at,
                updated_at,
            })),
        }
    }

    /// Compare-and-swap update so concurrent or stale workers cannot regress a move job.
    pub fn transition_move_job(
        &mut self,
        job_id: &str,
        expected: &MoveState,
        next: &MoveState,
        now_unix_seconds: i64,
    ) -> Result<()> {
        if !crate::move_service::is_valid_transition(expected, next) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid move job state transition",
            )
            .into());
        }
        let expected_json = serde_json::to_string(expected)?;
        let next_json = serde_json::to_string(next)?;
        let updated = self.connection.execute(
            "UPDATE move_jobs SET state_json = ?1, updated_at = ?2
             WHERE job_id = ?3 AND state_json = ?4",
            params![next_json, now_unix_seconds, job_id, expected_json],
        )?;
        if updated != 1 {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "move job state mismatch").into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{ApprovalIssuer, payload_digest};
    use crate::move_service::CopyTarget;

    #[test]
    fn approval_token_is_single_use_and_rejects_replay() {
        let mut db = Database::in_memory().unwrap();
        let digest = payload_digest(b"move-payload");
        let token = ApprovalToken {
            approval_id: "tok-1".into(),
            action: ApprovalAction::MoveToMailbox,
            account_id: "work".into(),
            target_digest: digest.clone(),
            issued_by: ApprovalIssuer::DesktopUi,
            expires_at: 2_000,
        };
        db.consume_approval_token(
            &token,
            ApprovalAction::MoveToMailbox,
            "work",
            &digest,
            1_000,
        )
        .unwrap();
        let replay = db.consume_approval_token(
            &token,
            ApprovalAction::MoveToMailbox,
            "work",
            &digest,
            1_001,
        );
        assert!(replay.is_err());
    }

    #[test]
    fn move_job_persists_and_enforces_cas_state_transitions() {
        let mut db = Database::in_memory().unwrap();
        let created = db
            .insert_move_job(
                "move-1",
                "work",
                "entry-1",
                "Archive",
                MoveStrategy::CopyExpungeUidplus,
                100,
            )
            .unwrap();
        assert_eq!(created.state, MoveState::Queued);

        db.transition_move_job("move-1", &MoveState::Queued, &MoveState::CopyInFlight, 101)
            .unwrap();
        // Stale writer attempting to transition from Queued must fail.
        assert!(
            db.transition_move_job(
                "move-1",
                &MoveState::Queued,
                &MoveState::OutcomeUnknown,
                102,
            )
            .is_err()
        );

        let target = CopyTarget {
            dest_uidvalidity: 9,
            dest_uid: 77,
        };
        db.transition_move_job(
            "move-1",
            &MoveState::CopyInFlight,
            &MoveState::Copied(target),
            103,
        )
        .unwrap();
        let loaded = db.get_move_job("move-1").unwrap().unwrap();
        assert_eq!(loaded.state, MoveState::Copied(target));
        assert_eq!(loaded.updated_at, 103);

        // Illegal transition skipping DeleteStoreInFlight/ExpungeInFlight must be rejected.
        assert!(
            db.transition_move_job(
                "move-1",
                &MoveState::Copied(target),
                &MoveState::Completed(target),
                104,
            )
            .is_err()
        );
        // Legal sequence: Copied -> DeleteStoreInFlight -> ExpungeInFlight -> Completed.
        db.transition_move_job(
            "move-1",
            &MoveState::Copied(target),
            &MoveState::DeleteStoreInFlight(target),
            104,
        )
        .unwrap();
        // Changing destination target mid-flight must be rejected.
        let other = CopyTarget {
            dest_uidvalidity: 9,
            dest_uid: 78,
        };
        assert!(
            db.transition_move_job(
                "move-1",
                &MoveState::DeleteStoreInFlight(target),
                &MoveState::ExpungeInFlight(other),
                105,
            )
            .is_err()
        );
        db.transition_move_job(
            "move-1",
            &MoveState::DeleteStoreInFlight(target),
            &MoveState::ExpungeInFlight(target),
            105,
        )
        .unwrap();
        db.transition_move_job(
            "move-1",
            &MoveState::ExpungeInFlight(target),
            &MoveState::Completed(target),
            106,
        )
        .unwrap();
        // Terminal state cannot regress.
        assert!(
            db.transition_move_job(
                "move-1",
                &MoveState::Completed(target),
                &MoveState::Queued,
                107,
            )
            .is_err()
        );
    }
}
