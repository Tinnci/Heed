use super::*;
use crate::model::FixtureEntry;

#[test]
fn search_revision_ignores_observation_and_sync_heartbeat_but_tracks_search_facts() {
    let mut db = Database::in_memory().unwrap();
    let snap = snapshot(7, true, &[1, 2]);
    db.sync_snapshot(&snap).unwrap();
    let id = db.list_messages(None, 1).unwrap().items[0].id.clone();
    let revision = |db: &Database| {
        db.local_index_status(None, None).unwrap()["source_revision"]
            .as_i64()
            .unwrap()
    };
    let initial = revision(&db);
    for kind in ["shown", "opened", "priority_up"] {
        db.record_interaction(&id, kind, 100).unwrap();
    }
    db.rebuild_priority_scores(100).unwrap();
    db.begin_sync_attempt(&snap.account_id, &snap.mailbox, 100)
        .unwrap();
    db.finish_sync_attempt(
        &snap.account_id,
        &snap.mailbox,
        101,
        None,
        Err("imap_sync_failed"),
    )
    .unwrap();
    db.sync_snapshot(&snap).unwrap();
    assert_eq!(revision(&db), initial);
    db.queue_set_seen("seen", &id, true, 102).unwrap();
    assert!(revision(&db) > initial);
    let seen_revision = revision(&db);
    db.connection
        .execute(
            "UPDATE mailbox_entries SET body='changed' WHERE id=?1",
            [&id],
        )
        .unwrap();
    assert!(revision(&db) > seen_revision);
}

#[test]
fn v7_migration_preserves_identity_pending_intent_and_content_and_versions_survive_reopen() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let id = db.list_messages(None, 1).unwrap().items[0].id.clone();
    db.queue_set_seen("intent", &id, true, 10).unwrap();
    db.record_interaction(&id, "opened", 11).unwrap();
    db.connection
        .execute_batch(
            "DROP TRIGGER read_entry_ai; DROP TRIGGER read_entry_ad;
            DROP TRIGGER read_entry_au; DROP TRIGGER read_content_au; DROP TRIGGER read_outbox_ai;
            DROP TRIGGER read_outbox_ad; DROP TRIGGER read_outbox_au;
            DROP TABLE content_versions; DROP TABLE search_state; PRAGMA user_version=7;",
        )
        .unwrap();
    // This fixture simulates an older schema, so remove tables that did not exist then.
    db.connection.execute_batch("DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts; DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order; DROP INDEX operation_queue_sequence;
            ALTER TABLE operation_outbox DROP COLUMN queue_sequence;").unwrap();
    let db = Database::from_connection(db.connection).unwrap();
    let original = db.get_message(&id).unwrap().unwrap();
    assert_eq!(original.body_page.version, 1);
    assert_eq!(
        db.get_operation("intent").unwrap().unwrap().status,
        "pending"
    );
    assert_eq!(
        db.connection
            .query_row("SELECT count(*) FROM interaction_events", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    db.connection
        .execute(
            "UPDATE mailbox_entries SET body='new 🙂 text' WHERE id=?1",
            [&id],
        )
        .unwrap();
    let error = db.get_message_chunk(&id, 2, 3, Some(1)).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<crate::error::CoreError>()
            .unwrap()
            .code(),
        "CONTENT_CHANGED"
    );
    let profile: String = db
        .connection
        .query_row("SELECT profile_id FROM search_state", [], |r| r.get(0))
        .unwrap();
    let db = Database::from_connection(db.connection).unwrap();
    assert_eq!(
        db.get_message_chunk(&id, 4, 1, Some(2))
            .unwrap()
            .unwrap()
            .body
            .as_deref(),
        Some("🙂")
    );
    assert_eq!(
        db.connection
            .query_row("SELECT profile_id FROM search_state", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        profile
    );
}

#[test]
fn database_backup_includes_uncheckpointed_wal_and_cleans_failed_destination() {
    let root = std::env::temp_dir().join(format!("heed-backup-test-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let source = root.join("source.db");
    let destination = root.join("backup.db");
    let mut db = Database::open(&source).unwrap();
    db.connection
        .execute_batch("PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    assert!(std::fs::metadata(root.join("source.db-wal")).unwrap().len() > 0);
    db.connection.execute_batch("BEGIN;").unwrap();
    assert!(db.backup_to(&destination).is_err());
    assert!(!destination.exists());
    // An independent read-only connection snapshots committed WAL state even
    // while the owner has a local transaction open.
    let independent = db.backup_profile().unwrap();
    let snapshot = Database::open(&independent).unwrap();
    assert_eq!(snapshot.list_messages(None, 10).unwrap().items.len(), 1);
    drop(snapshot);
    db.connection.execute_batch("ROLLBACK;").unwrap();
    db.backup_to(&destination).unwrap();
    let restored = Database::open(&destination).unwrap();
    assert_eq!(restored.list_messages(None, 10).unwrap().items.len(), 1);
    assert!(db.backup_to(&destination).is_err());
    drop(restored);
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn profile_lock_prevents_two_database_writers_and_releases_on_drop() {
    let root = std::env::temp_dir().join(format!("heed-lock-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let first = Database::open(&path).unwrap();
    let timeout: i64 = first
        .connection
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .unwrap();
    assert_eq!(timeout, 5000);
    assert!(Database::open(&path).is_err());
    drop(first);
    let reopened = Database::open(&path).unwrap();
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn sync_status_survives_failure_and_marks_crashed_attempt_interrupted() {
    let root = std::env::temp_dir().join(format!("heed-sync-status-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    db.begin_sync_attempt("account", "INBOX", 10).unwrap();
    let running = db.get_sync_status("account", "INBOX").unwrap().unwrap();
    assert_eq!(running.phase, "running");
    drop(db);

    let mut db = Database::open(&path).unwrap();
    let interrupted = db.get_sync_status("account", "INBOX").unwrap().unwrap();
    assert_eq!(interrupted.phase, "interrupted");
    assert_eq!(
        interrupted.error_code.as_deref(),
        Some("process_interrupted")
    );
    db.begin_sync_attempt("account", "INBOX", 20).unwrap();
    db.finish_sync_attempt("account", "INBOX", 21, Some(31), Err("imap_sync_failed"))
        .unwrap();
    let failed = db.get_sync_status("account", "INBOX").unwrap().unwrap();
    assert_eq!(failed.phase, "error");
    assert_eq!(failed.next_attempt_at, Some(31));
    db.begin_sync_attempt("account", "INBOX", 31).unwrap();
    let report = SyncReport {
        mailbox_id: "mailbox".into(),
        inserted: 1,
        updated: 0,
        deactivated: 0,
        uidvalidity_reset: false,
    };
    db.finish_sync_attempt("account", "INBOX", 32, Some(92), Ok(&report))
        .unwrap();
    let idle = db.get_sync_status("account", "INBOX").unwrap().unwrap();
    assert_eq!(idle.phase, "idle");
    assert_eq!(idle.last_success_at, Some(32));
    assert_eq!(idle.last_report.unwrap().inserted, 1);
    assert!(idle.error_code.is_none());
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

fn downgrade_submissions_to_v3(connection: &Connection) {
    connection
        .execute_batch(
            "DROP TABLE submission_payload;
             DROP TABLE submissions;
             CREATE TABLE submissions (
                 id TEXT PRIMARY KEY,
                 mime_sha256 TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 status TEXT NOT NULL,
                 sent_copy_status TEXT NOT NULL
             );",
        )
        .unwrap();
}

fn snapshot(uidvalidity: u64, complete: bool, uids: &[u64]) -> FixtureSnapshot {
    FixtureSnapshot {
        account_id: "local-test".into(),
        mailbox: "INBOX".into(),
        uidvalidity,
        uidnext: uids.iter().max().copied().unwrap_or(0) + 1,
        highest_modseq: None,
        complete,
        entries: uids
            .iter()
            .map(|uid| FixtureEntry {
                uid: *uid,
                internal_date: *uid as i64,
                sender: "sender@example.test".into(),
                subject: format!("Hello {uid}"),
                rfc_message_id: Some("<reused@example.test>".into()),
                in_reply_to: None,
                references_json: None,
                flags: vec![],
                body: Some(format!("Body {uid}")),
            })
            .collect(),
    }
}

#[test]
fn repeated_and_partial_sync_preserve_identity_until_complete_reconciliation() {
    let mut db = Database::in_memory().unwrap();
    assert_eq!(
        db.sync_snapshot(&snapshot(7, true, &[1, 2]))
            .unwrap()
            .inserted,
        2
    );
    let first = db.list_messages(None, 10).unwrap();
    assert_eq!(first.items.len(), 2);
    let original_id = first
        .items
        .iter()
        .find(|item| item.uid == 1)
        .unwrap()
        .id
        .clone();

    let repeat = db.sync_snapshot(&snapshot(7, true, &[1, 2])).unwrap();
    assert_eq!(
        (repeat.inserted, repeat.updated, repeat.deactivated),
        (0, 0, 0)
    );
    let mut session_flags = snapshot(7, true, &[1, 2]);
    for entry in &mut session_flags.entries {
        entry.flags.push("\\Recent".into());
    }
    assert_eq!(db.sync_snapshot(&session_flags).unwrap().updated, 0);

    db.sync_snapshot(&snapshot(7, false, &[2])).unwrap();
    assert_eq!(db.list_messages(None, 10).unwrap().items.len(), 2);

    let complete = db.sync_snapshot(&snapshot(7, true, &[2])).unwrap();
    assert_eq!(complete.deactivated, 1);
    assert_eq!(db.list_messages(None, 10).unwrap().items.len(), 1);
    assert!(db.get_message(&original_id).unwrap().is_none());
}

#[test]
fn range_reconciliation_only_deletes_observed_interval_and_commits_cursor() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1, 2, 1001, 1002]))
        .unwrap();
    let (recent, _) = db.begin_scan("local-test", "INBOX", 7, 1003, None).unwrap();
    let page = snapshot(7, false, &[1002]);
    db.apply_scan_page(&recent, &page.entries).unwrap();
    assert_eq!(db.finish_scan_range(&recent, 1001, 1002, None).unwrap(), 1);
    let remaining = db.list_messages(None, 10).unwrap().items;
    assert_eq!(
        remaining.iter().map(|item| item.uid).collect::<Vec<_>>(),
        vec![1002, 2, 1]
    );

    let (abandoned, _) = db.begin_scan("local-test", "INBOX", 7, 1003, None).unwrap();
    db.apply_scan_page(&abandoned, &[]).unwrap();
    let (history, _) = db.begin_scan("local-test", "INBOX", 7, 1003, None).unwrap();
    assert!(db.finish_scan_range(&abandoned, 1, 2, Some(3)).is_err());
    db.apply_scan_page(&history, &snapshot(7, false, &[1]).entries)
        .unwrap();
    assert_eq!(db.finish_scan_range(&history, 1, 2, Some(3)).unwrap(), 1);
    assert_eq!(
        db.mailbox_sync_state("local-test", "INBOX")
            .unwrap()
            .unwrap()
            .history_cursor_uid,
        3
    );
    let remaining = db.list_messages(None, 10).unwrap().items;
    assert_eq!(
        remaining.iter().map(|item| item.uid).collect::<Vec<_>>(),
        vec![1002, 1]
    );
}

#[test]
fn migrates_v5_mailbox_to_range_cursor() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    db.connection
        .execute_batch(
            "ALTER TABLE mailboxes DROP COLUMN history_cursor_uid; PRAGMA user_version = 5;",
        )
        .unwrap();
    // This fixture simulates an older schema, so remove tables that did not exist then.
    db.connection.execute_batch("DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts; DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order; DROP INDEX operation_queue_sequence;
            ALTER TABLE operation_outbox DROP COLUMN queue_sequence;").unwrap();
    let db = Database::from_connection(db.connection).unwrap();
    assert_eq!(
        db.mailbox_sync_state("local-test", "INBOX")
            .unwrap()
            .unwrap()
            .history_cursor_uid,
        1
    );
}

#[test]
fn shown_retention_previews_and_preserves_feedback_scores_and_export_sequences() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let id = db.list_messages(None, 10).unwrap().items[0].id.clone();
    let now = 200 * 86_400_000_i64;
    let cutoff = now - 90 * 86_400_000;
    db.record_interaction(&id, "shown", cutoff - 1).unwrap();
    db.record_interaction(&id, "opened", cutoff - 1).unwrap();
    db.record_interaction(&id, "priority_up", cutoff - 1)
        .unwrap();
    db.record_interaction(&id, "priority_down", cutoff - 1)
        .unwrap();
    db.record_interaction(&id, "shown", cutoff).unwrap();
    db.record_interaction(&id, "shown", now + 1).unwrap();
    let before = db.export_interactions(0, None, 100).unwrap();
    let scores = serde_json::to_value(db.list_priority(None, 10, now / 1000).unwrap()).unwrap();
    assert!(db.prune_shown_events(0, now, false).is_err());
    assert!(db.prune_shown_events(3651, now, false).is_err());
    let preview = db.prune_shown_events(90, now, true).unwrap();
    assert_eq!(preview["eligible"], 1);
    assert_eq!(preview["deleted"], 0);
    assert_eq!(
        db.export_interactions(0, None, 100).unwrap().items.len(),
        before.items.len()
    );
    let applied = db.prune_shown_events(90, now, false).unwrap();
    assert_eq!(applied["deleted"], 1);
    let remaining = db.export_interactions(0, None, 100).unwrap();
    assert_eq!(
        remaining
            .items
            .iter()
            .map(|e| e.sequence)
            .collect::<Vec<_>>(),
        vec![2, 3, 4, 5, 6]
    );
    assert_eq!(
        serde_json::to_value(db.list_priority(None, 10, now / 1000).unwrap()).unwrap(),
        scores
    );
    assert_eq!(db.prune_shown_events(90, now, false).unwrap()["deleted"], 0);
    assert_eq!(db.record_interaction(&id, "shown", now).unwrap(), 7);
    assert_eq!(db.list_messages(None, 10).unwrap().items.len(), 1);
}

#[test]
fn event_export_is_bounded_and_keeps_obsolete_identity_without_content() {
    let mut db = Database::in_memory().unwrap();
    assert!(db.export_interactions(0, None, 2).unwrap().items.is_empty());
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let id = db.list_messages(None, 10).unwrap().items[0].id.clone();
    for kind in ["shown", "opened", "priority_up"] {
        db.record_interaction(&id, kind, 123000).unwrap();
    }
    let first = db.export_interactions(0, None, 2).unwrap();
    assert_eq!(first.through_sequence, 3);
    assert_eq!(first.next_after_sequence, Some(2));
    db.record_interaction(&id, "opened", 124000).unwrap();
    db.sync_snapshot(&snapshot(8, true, &[1])).unwrap();
    let second = db
        .export_interactions(2, Some(first.through_sequence), 2)
        .unwrap();
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].sequence, 3);
    assert_eq!(second.items[0].entry_id, id);
    assert!(second.next_after_sequence.is_none());
    assert_eq!(
        db.export_interactions(3, None, 2).unwrap().items[0].sequence,
        4
    );
    let value = serde_json::to_value(&second.items[0]).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 5);
    assert_eq!(value["format_version"], 1);
    assert_eq!(value["occurred_at"], 123000);
    assert!(db.export_interactions(-1, None, 2).is_err());
    assert!(db.export_interactions(0, Some(-1), 2).is_err());
    assert!(db.export_interactions(0, None, 0).is_err());
    assert!(db.export_interactions(0, None, 501).is_err());
}

#[test]
fn uidvalidity_reset_does_not_reuse_old_entry_or_user_event() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let old_id = db.list_messages(None, 10).unwrap().items[0].id.clone();
    let event_id = db.record_interaction(&old_id, "opened", 123).unwrap();

    let report = db.sync_snapshot(&snapshot(8, true, &[1])).unwrap();
    let new_id = db.list_messages(None, 10).unwrap().items[0].id.clone();
    assert!(report.uidvalidity_reset);
    assert_ne!(old_id, new_id);
    assert_eq!(event_id, 1);
    assert!(db.get_message(&old_id).unwrap().is_none());
}

#[test]
fn search_and_keyset_pagination_use_current_entries() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1, 2, 3])).unwrap();
    assert_eq!(db.search("Hello", 10).unwrap().len(), 3);
    let first = db.list_messages(None, 1).unwrap();
    let second = db.list_messages(first.next_cursor.as_deref(), 1).unwrap();
    assert_eq!(first.items[0].uid, 3);
    assert_eq!(second.items[0].uid, 2);
    assert_ne!(first.items[0].id, second.items[0].id);
}

#[test]
fn same_uid_in_two_mailboxes_is_two_entries() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let mut sent = snapshot(7, true, &[1]);
    sent.mailbox = "Sent".into();
    db.sync_snapshot(&sent).unwrap();
    let items = db.list_messages(None, 10).unwrap().items;
    assert_eq!(items.len(), 2);
    assert_ne!(items[0].mailbox_id, items[1].mailbox_id);
    assert_ne!(items[0].id, items[1].id);
}

#[test]
fn newer_schema_is_rejected_before_mutation() {
    let connection = Connection::open_in_memory().unwrap();
    connection.pragma_update(None, "user_version", 20).unwrap();
    assert!(Database::from_connection(connection).is_err());
}

#[test]
fn body_cache_checks_remote_identity_and_is_idempotent() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let entry = db.list_messages(None, 1).unwrap().items.remove(0);
    let reference = db
        .remote_entry_ref(&entry.id, "local-test")
        .unwrap()
        .unwrap();
    assert_eq!(reference.uidvalidity, 7);
    assert!(
        db.store_message_content(
            &entry.id,
            "local-test",
            &reference,
            b"Subject: Hello\r\n\r\nBody 1",
            "Body 1",
            123,
        )
        .unwrap()
    );
    assert!(
        !db.store_message_content(
            &entry.id,
            "local-test",
            &reference,
            b"Subject: Hello\r\n\r\nBody 1",
            "Body 1",
            124,
        )
        .unwrap()
    );
    assert_eq!(
        db.get_message(&entry.id).unwrap().unwrap().body.as_deref(),
        Some("Body 1")
    );
    db.sync_snapshot(&snapshot(8, true, &[1])).unwrap();
    assert!(
        db.remote_entry_ref(&entry.id, "local-test")
            .unwrap()
            .is_none()
    );
    assert!(
        db.store_message_content(&entry.id, "local-test", &reference, b"old", "old", 125,)
            .is_err()
    );
}

#[test]
fn migrates_existing_v1_database_to_body_cache_schema() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    downgrade_submissions_to_v3(&db.connection);
    db.connection
        .execute_batch(
            "ALTER TABLE mailboxes DROP COLUMN history_cursor_uid;
                            DROP VIEW message_content;
                            ALTER TABLE mailboxes DROP COLUMN scan_in_progress;
                            PRAGMA user_version = 1;",
        )
        .unwrap();
    // This fixture simulates an older schema, so remove tables that did not exist then.
    db.connection.execute_batch("DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts; DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order; DROP INDEX operation_queue_sequence;
            ALTER TABLE operation_outbox DROP COLUMN queue_sequence;").unwrap();
    let db = Database::from_connection(db.connection).unwrap();
    let version: i64 = db
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 19);
    assert_eq!(db.list_messages(None, 10).unwrap().items.len(), 1);
}

#[test]
fn set_seen_intent_is_durable_idempotent_and_visible() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let entry_id = db.list_messages(None, 1).unwrap().items[0].id.clone();
    let first = db.queue_set_seen("cmd-1", &entry_id, true, 100).unwrap();
    let repeat = db.queue_set_seen("cmd-1", &entry_id, true, 200).unwrap();
    assert_eq!(first.id, repeat.id);
    assert_eq!(repeat.status, "pending");
    assert!(db.queue_set_seen("cmd-1", &entry_id, false, 300).is_err());
    assert_eq!(db.get_operation("cmd-1").unwrap().unwrap().id, first.id);
    assert_eq!(
        db.get_entry_operation(&entry_id).unwrap().unwrap().id,
        first.id
    );
    assert!(
        db.list_messages(None, 1).unwrap().items[0]
            .flags
            .contains(&"\\Seen".to_owned())
    );
    assert!(
        db.get_message(&entry_id)
            .unwrap()
            .unwrap()
            .summary
            .flags
            .contains(&"\\Seen".to_owned())
    );
    assert!(
        db.search("Hello", 10).unwrap()[0]
            .flags
            .contains(&"\\Seen".to_owned())
    );
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    assert!(
        db.list_messages(None, 1).unwrap().items[0]
            .flags
            .contains(&"\\Seen".to_owned())
    );
}

#[test]
fn interrupted_uid_store_is_recovered_as_outcome_unknown() {
    let root = std::env::temp_dir().join(format!("heed-seen-recovery-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let entry_id = db.list_messages(None, 1).unwrap().items[0].id.clone();
    let operation = db
        .queue_set_seen("seen-crash", &entry_id, true, 100)
        .unwrap();
    db.begin_set_seen_store(&operation).unwrap();
    assert_eq!(
        db.get_operation("seen-crash").unwrap().unwrap().status,
        "in_flight"
    );
    assert!(db.next_set_seen("local-test", "INBOX").unwrap().is_none());
    drop(db);

    let mut reopened = Database::open(&path).unwrap();
    assert_eq!(
        reopened
            .get_operation("seen-crash")
            .unwrap()
            .unwrap()
            .status,
        "outcome_unknown"
    );
    let pending = reopened
        .next_set_seen("local-test", "INBOX")
        .unwrap()
        .unwrap();
    assert_eq!(pending.id, operation.id);
    reopened
        .finish_set_seen(&pending, "conflict", None, None)
        .unwrap();
    assert_eq!(
        reopened
            .get_operation("seen-crash")
            .unwrap()
            .unwrap()
            .status,
        "conflict"
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn interrupted_scan_keeps_old_entries_until_a_new_scan_finishes() {
    let root = std::env::temp_dir().join(format!("heed-scan-{}", Uuid::new_v4()));
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1, 2, 3])).unwrap();
    let old_ids: Vec<String> = db
        .list_messages(None, 10)
        .unwrap()
        .items
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    let (abandoned, _) = db.begin_scan("local-test", "INBOX", 7, 4, None).unwrap();
    let page = snapshot(7, false, &[1]);
    db.apply_scan_page(&abandoned, &page.entries).unwrap();
    assert_eq!(db.list_messages(None, 10).unwrap().items.len(), 3);
    drop(db);

    let mut db = Database::open(&path).unwrap();
    let (current, _) = db.begin_scan("local-test", "INBOX", 7, 4, None).unwrap();
    assert!(db.apply_scan_page(&abandoned, &page.entries).is_err());
    assert!(db.finish_scan(&abandoned).is_err());
    let final_page = snapshot(7, false, &[2, 3]);
    let first = db.apply_scan_page(&current, &final_page.entries).unwrap();
    let repeat = db.apply_scan_page(&current, &final_page.entries).unwrap();
    assert_eq!((first.inserted, first.updated), (0, 0));
    assert_eq!((repeat.inserted, repeat.updated), (0, 0));
    assert_eq!(db.finish_scan(&current).unwrap(), 1);
    assert!(db.finish_scan(&current).is_err());
    let remaining = db.list_messages(None, 10).unwrap().items;
    assert_eq!(remaining.len(), 2);
    assert!(!remaining.iter().any(|entry| entry.id == old_ids[2]));
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn migrates_existing_v2_database_to_scan_schema() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    downgrade_submissions_to_v3(&db.connection);
    db.connection
        .execute_batch(
            "ALTER TABLE mailboxes DROP COLUMN history_cursor_uid;
                 ALTER TABLE mailboxes DROP COLUMN scan_in_progress; PRAGMA user_version = 2;",
        )
        .unwrap();
    // This fixture simulates an older schema, so remove tables that did not exist then.
    db.connection.execute_batch("DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts; DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order; DROP INDEX operation_queue_sequence;
            ALTER TABLE operation_outbox DROP COLUMN queue_sequence;").unwrap();
    let db = Database::from_connection(db.connection).unwrap();
    let version: i64 = db
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 19);
    assert_eq!(db.list_messages(None, 10).unwrap().items.len(), 1);
}

#[test]
fn submission_payload_is_frozen_and_unknown_is_not_retried() {
    let mut db = Database::in_memory().unwrap();
    let draft = SubmitDraft {
        command_id: "send-1".into(),
        account_id: "mail-account".into(),
        from: "sender@example.test".into(),
        to: vec!["recipient@example.test".into()],
        subject: "Hello".into(),
        body: "Frozen body".into(),
    };
    let (message_id, raw) = crate::smtp_source::build_mime(&draft).unwrap();
    let first = db.prepare_submission(&draft, &message_id, &raw, 1).unwrap();
    let (different_id, different_raw) = crate::smtp_source::build_mime(&draft).unwrap();
    let repeat = db
        .prepare_submission(&draft, &different_id, &different_raw, 2)
        .unwrap();
    assert_eq!(first.id, repeat.id);
    assert_eq!(first.message_id, repeat.message_id);
    assert_eq!(
        db.next_submission("mail-account")
            .unwrap()
            .unwrap()
            .raw_mime,
        raw
    );
    let mut changed = draft;
    changed.body = "Different body".into();
    assert!(
        db.prepare_submission(&changed, &different_id, &different_raw, 3)
            .is_err()
    );
    db.transition_submission(&first.id, "prepared", "outcome_unknown", None)
        .unwrap();
    assert!(db.next_submission("mail-account").unwrap().is_none());
    assert!(db.next_sent_copy("mail-account").unwrap().is_none());
    assert!(
        db.transition_sent_copy(&first.id, "not_started", "outcome_unknown")
            .is_err()
    );
    assert_eq!(
        db.get_submission("send-1").unwrap().unwrap().status,
        "outcome_unknown"
    );
    db.transition_submission(&first.id, "outcome_unknown", "accepted", Some("250"))
        .unwrap();
    assert!(
        db.transition_submission(&first.id, "outcome_unknown", "accepted", Some("250"))
            .is_err()
    );
    assert_eq!(
        db.next_sent_copy("mail-account")
            .unwrap()
            .unwrap()
            .record
            .id,
        first.id
    );
    db.transition_sent_copy(&first.id, "not_started", "outcome_unknown")
        .unwrap();
    assert!(db.next_sent_copy("mail-account").unwrap().is_none());
    assert_eq!(
        db.sent_copy_for_command("send-1")
            .unwrap()
            .unwrap()
            .record
            .sent_copy_status,
        "outcome_unknown"
    );
    db.transition_sent_copy(&first.id, "outcome_unknown", "saved")
        .unwrap();
    assert!(
        db.transition_sent_copy(&first.id, "outcome_unknown", "saved")
            .is_err()
    );
}

#[test]
fn migrates_existing_v3_submission_table() {
    let db = Database::in_memory().unwrap();
    downgrade_submissions_to_v3(&db.connection);
    db.connection
        .execute_batch(
            "ALTER TABLE mailboxes DROP COLUMN history_cursor_uid;
                 INSERT INTO submissions(id, mime_sha256, message_id, status, sent_copy_status)
             VALUES ('legacy', 'abc', '<legacy@example.test>', 'unknown', 'not_started');
             PRAGMA user_version = 3;",
        )
        .unwrap();
    // This fixture simulates an older schema, so remove tables that did not exist then.
    db.connection.execute_batch("DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts; DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order; DROP INDEX operation_queue_sequence;
            ALTER TABLE operation_outbox DROP COLUMN queue_sequence;").unwrap();
    let db = Database::from_connection(db.connection).unwrap();
    let version: i64 = db
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let count: i64 = db
        .connection
        .query_row(
            "SELECT count(*) FROM submissions WHERE id = 'legacy'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((version, count), (19, 1));
}

#[test]
fn priority_view_rebuilds_after_feedback_and_keeps_chronological_fallback() {
    let mut db = Database::in_memory().unwrap();
    let now = 1_700_000_000;
    let mut sample = snapshot(7, true, &[1, 2, 3]);
    for entry in &mut sample.entries {
        entry.internal_date = match entry.uid {
            1 => now - 10 * 86_400,
            2 => now - 3_600,
            _ => now - 60,
        };
    }
    db.sync_snapshot(&sample).unwrap();
    let chronological = db.list_messages(None, 10).unwrap();
    assert_eq!(chronological.items[0].uid, 3);
    let old_id = chronological
        .items
        .iter()
        .find(|entry| entry.uid == 1)
        .unwrap()
        .id
        .clone();
    let latest_id = chronological.items[0].id.clone();
    let baseline = db.list_priority(None, 10, now).unwrap();
    assert_eq!(baseline.mode, "priority");
    assert_eq!(baseline.items[0].message.uid, 3);
    db.record_interaction(&old_id, "priority_up", now).unwrap();
    let promoted = db.list_priority(None, 1, now).unwrap();
    assert_eq!(promoted.items[0].message.uid, 1);
    let reasons = &promoted.items[0].priority.as_ref().unwrap().reasons;
    assert!(
        reasons
            .iter()
            .any(|reason| reason.code == "explicit_priority_up")
    );
    assert_eq!(
        reasons.iter().map(|reason| reason.points).sum::<i32>(),
        promoted.items[0].priority.as_ref().unwrap().score
    );
    let old_cursor = promoted.next_cursor.clone().unwrap();
    db.record_interaction(&latest_id, "shown", now).unwrap();
    let after_shown = db.list_priority(None, 1, now).unwrap();
    assert_eq!(after_shown.source_revision, promoted.source_revision);
    db.record_interaction(&old_id, "priority_down", now + 1)
        .unwrap();
    assert!(db.list_priority(Some(&old_cursor), 1, now).is_err());
    let demoted = db.list_priority(None, 10, now).unwrap();
    assert_eq!(demoted.items.last().unwrap().message.uid, 1);
    db.record_interaction(&old_id, "opened", now + 2).unwrap();
    let learned = db.list_priority(None, 10, now).unwrap();
    assert!(
        learned.items[0]
            .priority
            .as_ref()
            .unwrap()
            .reasons
            .iter()
            .any(|reason| reason.code == "sender_opened_before")
    );
    db.connection
        .execute(
            "UPDATE priority_scores SET reasons_json = 'invalid-json' WHERE entry_id = ?1",
            [&latest_id],
        )
        .unwrap();
    assert_eq!(
        db.list_priority(None, 10, now).unwrap().mode,
        "chronological_fallback"
    );
    db.connection
        .execute_batch("DROP TABLE priority_state")
        .unwrap();
    let fallback = db.list_priority(None, 1, now).unwrap();
    assert_eq!(fallback.mode, "chronological_fallback");
    assert_eq!(fallback.items.len(), 1);
    assert_eq!(fallback.items[0].message.uid, 3);
    let second = db
        .list_priority(fallback.next_cursor.as_deref(), 1, now)
        .unwrap();
    assert_eq!(second.items[0].message.uid, 2);
    let third = db
        .list_priority(second.next_cursor.as_deref(), 1, now)
        .unwrap();
    assert_eq!(third.items[0].message.uid, 1);
    assert!(third.next_cursor.is_none());
}

#[test]
fn migrates_existing_v4_database_to_priority_schema() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    db.connection
        .execute_batch(
            "ALTER TABLE mailboxes DROP COLUMN history_cursor_uid;
             DROP TRIGGER priority_entry_ai;
             DROP TRIGGER priority_entry_ad;
             DROP TRIGGER priority_entry_au;
             DROP TRIGGER priority_interaction_ai;
             DROP TRIGGER priority_outbox_ai;
             DROP TRIGGER priority_outbox_au;
             DROP TABLE priority_scores;
             DROP TABLE priority_state;
             PRAGMA user_version = 4;",
        )
        .unwrap();
    // This fixture simulates an older schema, so remove tables that did not exist then.
    db.connection.execute_batch("DROP TABLE seen_execution_attempts; DROP TABLE seen_execution_accounts; DROP INDEX IF EXISTS outbox_active_entry_idx; DROP INDEX operation_entry_order; DROP TRIGGER operation_queue_order; DROP INDEX operation_queue_sequence;
            ALTER TABLE operation_outbox DROP COLUMN queue_sequence;").unwrap();
    let mut db = Database::from_connection(db.connection).unwrap();
    let version: i64 = db
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 19);
    assert_eq!(
        db.list_priority(None, 10, 1_700_000_000)
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn cjk_search_uses_trigram_fts_and_falls_back_for_short_terms() {
    let mut db = Database::in_memory().unwrap();
    db.sync_snapshot(&snapshot(7, true, &[1])).unwrap();
    let entry = db.list_messages(None, 1).unwrap().items.remove(0);
    db.connection
        .execute(
            "UPDATE mailbox_entries SET subject = ?1, body = ?2 WHERE id = ?3",
            params!["项目周报", "今天提交软件开发日报并同步测试进度", &entry.id],
        )
        .unwrap();

    // Direct check against the trigram virtual table proves trigger upkeep on UPDATE.
    let trigram_hits: i64 = db
        .connection
        .query_row(
            "SELECT count(*) FROM entries_fts_trigram WHERE entries_fts_trigram MATCH ?1",
            [crate::application::literal_fts("软件开发日报")],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(trigram_hits, 1);

    // Lexical mode routes >= 3 char CJK queries through entries_fts_trigram with bm25.
    let lexical = db
        .search_local(&LocalSearchParams {
            query: "软件开发日报".into(),
            mode: "lexical".into(),
            sort: "relevance".into(),
            account_id: None,
            mailbox: None,
            sender: None,
            subject: None,
            since: None,
            before: None,
            unread: false,
            limit: 10,
            cursor: None,
        })
        .unwrap();
    assert_eq!(lexical["items"].as_array().unwrap().len(), 1);
    assert_eq!(lexical["items"][0]["relevance"]["method"], "bm25");
    assert_eq!(lexical["items"][0]["match"]["field"], "body");

    // Substring mode also hits entries_fts_trigram while preserving chronological contract.
    let sub = db
        .search_local(&LocalSearchParams {
            query: "软件开发日报".into(),
            mode: "substring".into(),
            sort: "date_desc".into(),
            account_id: None,
            mailbox: None,
            sender: None,
            subject: None,
            since: None,
            before: None,
            unread: false,
            limit: 10,
            cursor: None,
        })
        .unwrap();
    assert_eq!(sub["items"].as_array().unwrap().len(), 1);
    assert_eq!(sub["items"][0]["relevance"]["method"], "chronological");

    // Updating body removes the old trigram entry and indexes the new text.
    db.connection
        .execute(
            "UPDATE mailbox_entries SET body = ?1 WHERE id = ?2",
            params!["已改为版本发布总结日报", &entry.id],
        )
        .unwrap();
    let old_hits = db
        .search_local(&LocalSearchParams {
            query: "软件开发日报".into(),
            mode: "lexical".into(),
            sort: "relevance".into(),
            account_id: None,
            mailbox: None,
            sender: None,
            subject: None,
            since: None,
            before: None,
            unread: false,
            limit: 10,
            cursor: None,
        })
        .unwrap();
    assert!(old_hits["items"].as_array().unwrap().is_empty());

    // 2-char CJK query cannot form a trigram and still matches via instr() fallback.
    let short_hits = db
        .search_local(&LocalSearchParams {
            query: "日报".into(),
            mode: "lexical".into(),
            sort: "relevance".into(),
            account_id: None,
            mailbox: None,
            sender: None,
            subject: Some("项目周报".into()),
            since: None,
            before: None,
            unread: false,
            limit: 10,
            cursor: None,
        })
        .unwrap();
    assert_eq!(short_hits["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        short_hits["items"][0]["relevance"]["method"],
        "chronological"
    );
}

#[test]
fn list_local_mailboxes_and_scoped_list_messages() {
    let mut db = Database::in_memory().unwrap();
    let mut inbox = snapshot(7, true, &[1, 2]);
    inbox.mailbox = "INBOX".into();
    inbox.entries[0].flags = vec!["\\Seen".into()];
    inbox.entries[1].flags = vec![];
    db.sync_snapshot(&inbox).unwrap();

    let mut archive = snapshot(9, true, &[10]);
    archive.mailbox = "Archive".into();
    archive.entries[0].flags = vec![];
    db.sync_snapshot(&archive).unwrap();

    let mailboxes = db.list_local_mailboxes().unwrap();
    let items = mailboxes["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["mailbox"], "Archive");
    assert_eq!(items[0]["message_count"], 1);
    assert_eq!(items[0]["unread_count"], 1);
    assert_eq!(items[0]["sync_phase"], "idle");
    assert_eq!(items[1]["mailbox"], "INBOX");
    assert_eq!(items[1]["message_count"], 2);
    assert_eq!(items[1]["unread_count"], 1);

    let scoped = db
        .list_messages_scoped(None, 10, Some("local-test"), Some("Archive"))
        .unwrap();
    assert_eq!(scoped.items.len(), 1);
    assert_eq!(scoped.items[0].uid, 10);

    let missing = db
        .list_messages_scoped(None, 10, Some("other"), None)
        .unwrap();
    assert!(missing.items.is_empty());
}
