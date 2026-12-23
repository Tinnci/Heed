"""Actual packaged GUI retention actions on a disposable offline fixture only."""

import hashlib
import json
import sqlite3
import time
from contextlib import closing
from pathlib import Path


def seed_retention(database):
    """Called only after fixture import exits, before starting the isolated GUI."""
    now = time.time_ns() // 1_000_000
    with closing(sqlite3.connect(database)) as connection, connection:
        assert connection.execute("SELECT id FROM accounts").fetchall() == [("gui-test",)]
        assert connection.execute("SELECT count(*) FROM interaction_events").fetchone() == (0,)
        entry_id = connection.execute(
            "SELECT id FROM mailbox_entries WHERE subject = 'Packaged GUI probe'"
        ).fetchone()[0]
        rows = []
        for kind, age_days in [
            ("shown", 200),
            ("opened", 200),
            ("shown", 100),
            ("priority_up", 200),
            ("priority_down", 100),
            ("shown", 1),
        ]:
            timestamp = now - age_days * 86_400_000
            cursor = connection.execute(
                "INSERT INTO interaction_events(occurred_at, entry_id, kind) VALUES (?, ?, ?)",
                (timestamp, entry_id, kind),
            )
            rows.append(
                {
                    "format_version": 1,
                    "sequence": cursor.lastrowid,
                    "occurred_at": timestamp,
                    "entry_id": entry_id,
                    "kind": kind,
                }
            )
    return rows


def snapshot(path):
    # Inspect GUI-created backups only, never mutate the running profile.
    with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)) as connection:
        assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        return {
            "entries": connection.execute("SELECT * FROM mailbox_entries ORDER BY id").fetchall(),
            "operations": connection.execute(
                "SELECT * FROM operation_outbox ORDER BY id"
            ).fetchall(),
            "events": connection.execute(
                "SELECT sequence, occurred_at, entry_id, kind FROM interaction_events ORDER BY sequence"
            ).fetchall(),
            "prunes": connection.execute(
                "SELECT count(*) FROM change_log WHERE kind = 'interaction_events_pruned'"
            ).fetchone()[0],
        }


def exercise_retention(
    seed, events, exported, backup, get, click, wait_for, set_value, key, capture
):
    removed = {seed[0]["sequence"], seed[2]["sequence"]}
    assert all(item in events for item in seed)
    original_export = exported.read_bytes()
    original_backup = hashlib.sha256(backup.read_bytes()).hexdigest()
    before = snapshot(backup)
    assert before["prunes"] == 0

    def make_backup():
        previous = get("#backup-path", "property/value")
        click("#backup-start")
        wait_for(
            lambda: (
                get("#backup-path", "property/value") not in ("", previous)
                and get("#backup-start", "enabled")
            ),
            "fresh retention GUI backup",
        )
        return snapshot(Path(get("#backup-path", "property/value")))

    def preview(count):
        click("#retention-preview")
        wait_for(
            lambda: (
                f"预览：{count} 条" in get("#retention-message")
                and get("#retention-preview", "enabled")
            ),
            "retention preview count",
        )
        assert get("#retention-apply", "enabled") == (count > 0)

    assert get("#retention-days", "property/value") == "90"
    assert not get("#retention-apply", "enabled")
    preview(2)
    set_value("#retention-days", "180")
    assert not get("#retention-apply", "enabled"), "edited days must invalidate preview"
    preview(1)
    set_value("#retention-days", "90")
    assert not get("#retention-apply", "enabled")
    preview(2)
    key("\ue00c")
    wait_for(
        lambda: not get("#export-dialog", "property/open"), "cancel positive retention preview"
    )
    click("#export-button")
    wait_for(lambda: get("#export-dialog", "property/open"), "reopen retention dialog")
    assert not get("#retention-apply", "enabled"), "closing must invalidate positive preview"
    cancelled = make_backup()
    assert cancelled["prunes"] == 0
    assert cancelled["events"] == before["events"], "preview and cancel must not delete events"

    # Collapse unrelated tasks so the actual action and result fit in a narrow window.
    for section in ("#backup-section", "#event-export-section"):
        if get(section, "property/open"):
            click(section + " summary")
    preview(2)
    capture("retention-positive-preview.png")
    click("#retention-apply")
    wait_for(
        lambda: (
            "已删除 2 条过期显示记录" in get("#retention-message")
            and get("#retention-preview", "enabled")
        ),
        "explicit GUI retention deletion",
    )
    assert not get("#retention-apply", "enabled"), "apply must consume the preview"
    capture("retention-applied.png")
    preview(0)

    after = make_backup()
    assert after["entries"] == before["entries"], "mail/cache must be unchanged"
    assert after["operations"] == before["operations"], "pending Seen must be unchanged"
    assert after["events"] == [item for item in cancelled["events"] if item[0] not in removed]
    assert after["prunes"] == 1, "exactly one nonempty deletion must be persisted"
    assert exported.read_bytes() == original_export, "cleanup must not rewrite old exports"
    assert hashlib.sha256(backup.read_bytes()).hexdigest() == original_backup

    previous = get("#export-path", "property/value")
    click("#export-start")
    wait_for(
        lambda: (
            get("#export-path", "property/value") not in ("", previous)
            and get("#export-start", "enabled")
        ),
        "post-retention GUI event export",
    )
    after_file = Path(get("#export-path", "property/value"))
    after_events = [json.loads(line) for line in after_file.read_text().splitlines()]
    assert after_events == [item for item in events if item["sequence"] not in removed]
    assert all(item in after_events for item in seed if item["sequence"] not in removed)
    # Keep content-free counts and exact artifact hashes after temporary profile cleanup.
    report = {
        "retention_apply": True,
        "retention_deleted_shown": len(removed),
        "retention_changed_days_invalidated": True,
        "retention_close_invalidated": True,
        "retention_preview_no_mutation": True,
        "retention_durable_events_preserved": True,
        "retention_cached_mail_pending_seen_preserved": True,
        "retention_old_export_backup_unchanged": True,
        "retention_export_before_count": len(events),
        "retention_export_after_count": len(after_events),
        "retention_export_before_sha256": hashlib.sha256(original_export).hexdigest(),
        "retention_export_after_sha256": hashlib.sha256(after_file.read_bytes()).hexdigest(),
    }
    return after_events, removed, report


def verify_retention_persisted(backup, events, removed):
    state = snapshot(backup)
    assert state["prunes"] == 1
    assert not (removed & {item[0] for item in state["events"]})
    assert not (removed & {item["sequence"] for item in events})
