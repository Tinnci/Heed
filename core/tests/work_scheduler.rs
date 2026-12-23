use heed_core::work_scheduler::ContentScheduler;

#[test]
fn observed_backfill_bounds_interactive_burst() {
    let scheduler = ContentScheduler::default();
    let active = scheduler.try_interactive().unwrap();
    scheduler.set_background_pending(true);
    assert!(scheduler.try_background().is_none());
    drop(active);
    for _ in 0..3 {
        let permit = scheduler.try_interactive().unwrap();
        assert!(scheduler.try_background().is_none());
        drop(permit);
    }
    assert!(scheduler.try_interactive().is_none());
    let background = scheduler.try_background().unwrap();
    assert!(scheduler.try_interactive().is_none());
    drop(background);
    assert!(scheduler.try_interactive().is_some());
}

#[test]
fn pause_or_empty_queue_releases_reserved_turn_without_preemption() {
    let scheduler = ContentScheduler::default();
    scheduler.set_background_pending(true);
    for _ in 0..3 {
        drop(scheduler.try_interactive().unwrap());
    }
    assert!(scheduler.try_interactive().is_none());
    scheduler.set_background_pending(false);
    let active = scheduler.try_interactive().unwrap();
    assert!(scheduler.try_background().is_none());
    assert!(scheduler.try_idle().is_none());
    scheduler.set_background_pending(true);
    assert!(scheduler.try_background().is_none());
    drop(active);
    assert!(scheduler.try_background().is_some());
}

#[test]
fn disabled_or_recovered_runtime_has_no_stale_reservation() {
    let scheduler = ContentScheduler::default();
    for _ in 0..100 {
        drop(scheduler.try_interactive().unwrap());
    }
    assert!(scheduler.try_background().is_none());
    let idle = scheduler.try_idle().unwrap();
    assert!(scheduler.try_interactive().is_none());
    drop(idle);
    assert!(scheduler.try_interactive().is_some());
}

#[test]
fn permit_unwind_releases_activity() {
    let scheduler = ContentScheduler::default();
    let result = std::panic::catch_unwind(|| {
        let _permit = scheduler.try_interactive().unwrap();
        panic!("synthetic worker failure");
    });
    assert!(result.is_err());
    assert!(scheduler.try_interactive().is_some());
}

#[test]
fn durable_probe_tracks_queued_running_cancelled_and_recovered_jobs() {
    use heed_core::{db::Database, model::FixtureSnapshot};
    use serde_json::json;
    let root = std::env::temp_dir().join(format!("heed-scheduler-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("mail.db");
    let mut db = Database::open(&path).unwrap();
    assert!(!db.background_content_pending().unwrap());
    let fixture: FixtureSnapshot = serde_json::from_value(json!({
        "account_id":"a","mailbox":"INBOX","uidvalidity":1,"uidnext":2,
        "complete":true,"entries":[{"uid":1,"internal_date":1,
        "sender":"s@example.test","subject":"queued"}]
    }))
    .unwrap();
    db.sync_snapshot(&fixture).unwrap();
    let id = db.list_messages(None, 1).unwrap().items.remove(0).id;
    let reference = db.remote_entry_ref(&id, "a").unwrap().unwrap();
    db.cache_raw_source(
        &id,
        "a",
        &reference,
        b"Content-Type: text/plain\r\n\r\nqueued",
        1,
    )
    .unwrap();
    assert!(db.background_content_pending().unwrap());
    db.claim_index_job(2).unwrap().unwrap();
    assert!(!db.background_content_pending().unwrap());
    db.set_background_indexing_paused(true).unwrap();
    drop(db);
    let mut recovered = Database::open(&path).unwrap();
    assert!(recovered.background_indexing_paused().unwrap());
    assert!(recovered.background_content_pending().unwrap());
    recovered.cancel_index_jobs(3).unwrap();
    assert!(!recovered.background_content_pending().unwrap());
    drop(recovered);
    std::fs::remove_dir_all(root).unwrap();
}
