"""Real-profile network recovery and event verification; reports contain no mail data."""

import hashlib
import importlib.util
import json
import os
import re
import sqlite3
import stat
from contextlib import closing
from pathlib import Path

from real_trial_reading import ReadOnlyOracle, require


def rows(database, sql, values=()):
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
        return db.execute(sql, values).fetchall()


def save_journal(root, record, *, first=False):
    path = root / "offline-recovery.json"
    if first:
        require(not path.exists(), "recovery_journal_already_exists")
    temporary = root / "offline-recovery.tmp"
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as output:
        json.dump(record, output)
        output.flush()
        os.fsync(output.fileno())
    os.replace(temporary, path)


def prepare(root, password):
    """Read-only online preflight before the isolated-network GUI process starts."""
    settings = json.loads((root / "settings.json").read_text())
    database = root / "data/dev.heed.mail/heed.db"
    previous = json.loads((root / "reading-recovery.json").read_text())
    require(previous.get("original_flags_restored") is True, "recovery_reading_trial_unfinished")
    require(
        not rows(
            database,
            "SELECT 1 FROM operation_outbox WHERE status IN ('pending','in_flight','outcome_unknown')",
        ),
        "recovery_existing_pending_operation",
    )
    entry, uid, epoch = previous["entry_id"], previous["uid"], previous["uidvalidity"]
    require(
        rows(
            database,
            """SELECT e.uid,e.uidvalidity FROM mailbox_entries e JOIN mailboxes m ON e.mailbox_id=m.id
        WHERE e.id=? AND e.active=1 AND e.body IS NOT NULL AND m.account_id=? AND m.server_name='INBOX' """,
            (entry, settings["account_id"]),
        )
        == [(uid, epoch)],
        "recovery_cache_identity_missing",
    )
    with closing(ReadOnlyOracle(settings, password)) as oracle:
        snapshot = oracle.snapshot(epoch)
    require(uid in snapshot, "recovery_remote_missing")
    record = {
        "entry_id": entry,
        "uid": uid,
        "uidvalidity": epoch,
        "original_seen": b"\\seen" in snapshot[uid],
        "original_flags": {
            str(key): [flag.decode("ascii") for flag in sorted(flags)]
            for key, flags in snapshot.items()
        },
        "config_sha256": hashlib.sha256(
            (root / "data/dev.heed.mail/imap.json").read_bytes()
        ).hexdigest(),
        "offline_requested": False,
        "offline_completed": False,
        "restore_requested": False,
        "completed": False,
    }
    save_journal(root, record, first=True)


def load_trial(database, root):
    record = json.loads((root / "offline-recovery.json").read_text())
    require(re.fullmatch(r"[a-zA-Z0-9_-]+", record["entry_id"]), "recovery_invalid_entry")
    require(
        hashlib.sha256((database.parent / "imap.json").read_bytes()).hexdigest()
        == record["config_sha256"],
        "recovery_config_changed",
    )
    return record


def export_events(database, report, *, get, click, wait, capture):
    click("#export-button")
    if not get("#event-export-section", "property/open"):
        click("#event-export-section summary")
    before_export = rows(database, "SELECT coalesce(max(sequence),0) FROM interaction_events")[0][0]
    click("#export-start")
    wait(lambda: "已导出" in get("#export-message"), "recovery_export_timeout")
    path = Path(get("#export-path", "property/value")).resolve(strict=True)
    require(
        path.parent == database.parent / "exports" and path.suffix == ".jsonl",
        "recovery_export_location",
    )
    require(stat.S_IMODE(path.stat().st_mode) == 0o600, "recovery_export_permissions")
    spec = importlib.util.spec_from_file_location(
        "trial_event_summary", Path(__file__).with_name("summarize-events.py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    with path.open("rb") as source:
        summary = module.summarize(source, module.utc_offset("+08:00"))
    events = [json.loads(line) for line in path.read_text().splitlines()]
    upper = summary["last_sequence"] or 0
    expected = rows(
        database,
        "SELECT sequence,occurred_at,entry_id,kind FROM interaction_events WHERE sequence<=? ORDER BY sequence",
        (upper,),
    )
    require(
        [
            (event["sequence"], event["occurred_at"], event["entry_id"], event["kind"])
            for event in events
        ]
        == expected,
        "recovery_export_database_mismatch",
    )
    # Already queued shown/opened RPCs may finish while the modal is open. The
    # export contract is a bounded snapshot, not a freeze of concurrent writers.
    require(upper >= before_export, "recovery_export_missing_preexisting_events")
    later = rows(database, "SELECT count(*) FROM interaction_events WHERE sequence>?", (upper,))[0][
        0
    ]
    report["event_export"] = {
        "matches_database_through_snapshot": True,
        "covers_preexisting_events": True,
        "events_appended_after_snapshot": later,
        "mode_0600": True,
        "summary": summary,
        "raw_file_retained_privately": True,
    }
    capture("events-private.png")
    click("#export-close")
    return path


def offline_trial(database, root, report, *, get, click, fill, execute, wait, capture, restart):
    record = load_trial(database, root)
    resuming = record["offline_requested"]
    require(
        not record["offline_completed"] and not record["restore_requested"],
        "recovery_offline_already_completed",
    )
    entry = record["entry_id"]
    desired = not record["original_seen"]
    if resuming:
        require("operation_id" in record, "recovery_submission_receipt_unknown")
        require(
            rows(
                database,
                "SELECT entry_id,desired_state,status FROM operation_outbox WHERE id=?",
                (record["operation_id"],),
            )
            == [(entry, "seen" if desired else "unseen", "pending")],
            "recovery_resume_requires_same_pending_operation",
        )
        watermark = (
            rows(
                database, "SELECT rowid FROM operation_outbox WHERE id=?", (record["operation_id"],)
            )[0][0]
            - 1
        )
    else:
        watermark = rows(database, "SELECT coalesce(max(rowid),0) FROM operation_outbox")[0][0]
    selector = f'.message-row[data-message-id="{entry}"]'
    body = rows(database, "SELECT body FROM mailbox_entries WHERE id=?", (entry,))[0][0]
    cache = rows(
        database, "SELECT entry_id,raw_mime,fetched_at FROM message_content ORDER BY entry_id"
    )
    original_operations = rows(
        database, "SELECT * FROM operation_outbox WHERE rowid<=? ORDER BY rowid", (watermark,)
    )
    events_before = rows(database, "SELECT * FROM interaction_events ORDER BY sequence")
    facts = report["offline_recovery"] = {
        "completed": False,
        "gui_toggle_requests": 0,
        "resumed_existing_pending": resuming,
    }
    wait(lambda: "同步失败" in get("#sync-state"), "recovery_network_failure_not_visible")
    wait(
        lambda: (
            entry
            in execute(
                'return [...document.querySelectorAll(".message-row")].map(e=>e.dataset.messageId)'
            )
        ),
        "recovery_offline_list_timeout",
    )
    click(selector)
    wait(
        lambda: get("#reader-body") == body and (resuming or get("#seen-button", "enabled")),
        "recovery_cached_read_timeout",
    )
    capture("offline-read-private.png")
    # A cached body token verifies that searching still works without network.
    word = next(iter(re.findall(r"[^\W_]{4,64}", body)), None)
    require(word, "recovery_no_search_token")
    query = '"' + word + '"'
    expected = {
        row[0]
        for row in rows(
            database,
            """SELECT e.id FROM entries_fts JOIN mailbox_entries e
        ON e.rowid=entries_fts.rowid WHERE entries_fts MATCH ? AND e.active=1""",
            (query,),
        )
    }
    fill("#search-input", query)
    click("#search-form button")
    wait(
        lambda: (
            set(
                execute(
                    'return [...document.querySelectorAll(".message-row")].map(e=>e.dataset.messageId)'
                )
            )
            == expected
        ),
        "recovery_offline_search_timeout",
    )
    fill("#search-input", "")
    click("#search-form button")
    if not resuming:
        wait(lambda: get("#seen-button", "enabled"), "recovery_offline_seen_timeout")
        require(
            get("#seen-button") == ("标为已读" if desired else "标为未读"),
            "recovery_offline_seen_stale",
        )
        record["offline_requested"] = True
        save_journal(root, record)
        facts["gui_toggle_requests"] = 1
        click("#seen-button")

    def pending():
        result = rows(
            database,
            "SELECT id,entry_id,desired_state,status FROM operation_outbox WHERE rowid>?",
            (watermark,),
        )
        require(len(result) <= 1, "recovery_multiple_offline_operations")
        if result and result[0][1:] == (entry, "seen" if desired else "unseen", "pending"):
            return result[0][0]

    record["operation_id"] = wait(pending, "recovery_pending_timeout")
    save_journal(root, record)
    wait(lambda: "已在本地保存" in get("#operation-state"), "recovery_local_acceptance_timeout")
    require(not get("#seen-button", "enabled"), "recovery_pending_toggle_enabled")
    capture("offline-pending-private.png")
    pending_before = rows(
        database,
        "SELECT id,entry_id,desired_state,status FROM operation_outbox WHERE id=?",
        (record["operation_id"],),
    )
    restart()
    wait(lambda: "同步失败" in get("#sync-state"), "recovery_restart_network_failure_timeout")
    wait(
        lambda: (
            entry
            in execute(
                'return [...document.querySelectorAll(".message-row")].map(e=>e.dataset.messageId)'
            )
        ),
        "recovery_restarted_list_timeout",
    )
    click(selector)
    wait(
        lambda: get("#reader-body") == body and "已在本地保存" in get("#operation-state"),
        "recovery_restarted_read_timeout",
    )
    require(
        rows(
            database,
            "SELECT id,entry_id,desired_state,status FROM operation_outbox WHERE id=?",
            (record["operation_id"],),
        )
        == pending_before,
        "recovery_pending_identity_changed",
    )
    require(
        rows(database, "SELECT * FROM operation_outbox WHERE rowid<=? ORDER BY rowid", (watermark,))
        == original_operations,
        "recovery_prior_operations_changed",
    )
    require(
        rows(database, "SELECT entry_id,raw_mime,fetched_at FROM message_content ORDER BY entry_id")
        == cache,
        "recovery_cache_changed",
    )
    require(
        rows(
            database,
            "SELECT * FROM interaction_events WHERE sequence<=? ORDER BY sequence",
            (events_before[-1][0],),
        )
        == events_before,
        "recovery_events_lost",
    )
    facts.update(
        completed=True,
        cached_body_unchanged=True,
        cached_search=True,
        same_pending_operation_after_restart=True,
        earlier_operations_and_events_preserved=True,
    )
    capture("offline-reopened-private.png")
    exported = export_events(database, report, get=get, click=click, wait=wait, capture=capture)
    record["offline_export"] = str(exported)
    record["offline_completed"] = True
    save_journal(root, record)


def finish_trial(
    database, root, settings, password, report, *, get, click, wait, capture, **unused
):
    record = load_trial(database, root)
    require(
        record["offline_completed"] and not record["restore_requested"],
        "recovery_not_ready_to_finish",
    )
    entry, uid, epoch = record["entry_id"], record["uid"], record["uidvalidity"]
    original_seen = record["original_seen"]
    facts = report["online_recovery"] = {"completed": False, "gui_toggle_requests": 0}
    wait(
        lambda: (
            rows(
                database,
                "SELECT entry_id,desired_state,status FROM operation_outbox WHERE id=?",
                (record["operation_id"],),
            )
            == [(entry, "unseen" if original_seen else "seen", "remote_confirmed")]
        ),
        "recovery_queued_operation_not_confirmed",
        seconds=90,
    )
    original = {
        int(key): {flag.encode("ascii") for flag in flags}
        for key, flags in record["original_flags"].items()
    }
    changed = {key: set(flags) for key, flags in original.items()}
    if original_seen:
        changed[uid].discard(b"\\seen")
    else:
        changed[uid].add(b"\\seen")
    with closing(ReadOnlyOracle(settings, password)) as oracle:
        require(oracle.snapshot(epoch) == changed, "recovery_pending_remote_mismatch")
        facts["queued_operation_confirmed_with_fresh_connection"] = True
        click(f'.message-row[data-message-id="{entry}"]')
        wait(
            lambda: get("#seen-button", "enabled") and "服务器已确认" in get("#operation-state"),
            "recovery_online_reader_timeout",
        )
        capture("online-confirmed-private.png")
        require(
            get("#seen-button") == ("标为已读" if original_seen else "标为未读"),
            "recovery_restore_button_stale",
        )
        watermark = rows(database, "SELECT coalesce(max(rowid),0) FROM operation_outbox")[0][0]
        record["restore_requested"] = True
        save_journal(root, record)
        facts["gui_toggle_requests"] = 1
        click("#seen-button")
        wait(
            lambda: (
                rows(
                    database,
                    "SELECT entry_id,desired_state,status FROM operation_outbox WHERE rowid>?",
                    (watermark,),
                )
                == [(entry, "seen" if original_seen else "unseen", "remote_confirmed")]
            ),
            "recovery_restore_timeout",
            seconds=90,
        )
        require(oracle.snapshot(epoch) == original, "recovery_original_flags_not_restored")
        require(
            not rows(
                database,
                "SELECT 1 FROM operation_outbox WHERE status IN ('pending','in_flight','outcome_unknown')",
            ),
            "recovery_unfinished_operations_remain",
        )
    exported = export_events(database, report, get=get, click=click, wait=wait, capture=capture)
    earlier = [json.loads(line) for line in Path(record["offline_export"]).read_text().splitlines()]
    current = [json.loads(line) for line in exported.read_text().splitlines()]
    require(current[: len(earlier)] == earlier, "recovery_offline_export_not_preserved")
    facts.update(
        completed=True,
        original_flags_restored=True,
        no_unfinished_operations=True,
        offline_events_preserved=True,
    )
    record.update(completed=True, final_export=str(exported))
    save_journal(root, record)
