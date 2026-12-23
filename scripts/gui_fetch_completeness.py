"""Actual packaged WebView smoke for incomplete tagged-OK FETCH responses."""

import sqlite3
from pathlib import Path

from script_modules import load_script

boundaries = load_script("boundaries", Path(__file__).with_name("test-fetch-boundaries.py"))


def exercise(server, database, get, click, search, wait_for, row_count, capture):
    def state():
        return boundaries.snapshot(database)

    def sync_status():
        with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
            return db.execute(
                "SELECT phase,last_started_at,last_success_at,last_error_at,error_code,next_attempt_at FROM sync_status"
            ).fetchone()

    wait_for(
        lambda: row_count() == 3 and "上次同步成功" in get("#sync-state"), "synthetic baseline"
    )
    baseline = state()
    ids = {r[1]: r[0] for r in baseline["entries"]}
    for uid in (1, 2):
        click(f'.message-row[data-message-id="{ids[uid]}"]')
        wait_for(lambda: f"Cached MIME {uid}" in get("#reader-body"), f"real MIME fetch {uid}")
    before = state()
    assert len(before["mime"]) == 2
    server.uids, server.fault = [1, 2], "missing"
    click("#sync-button")
    wait_for(lambda: "同步失败 · 已安排重试" in get("#sync-state"), "incomplete FETCH retry state")
    first = sync_status()
    assert first[4] == "imap_sync_failed" and first[5] - first[3] == 10
    failed = state()
    assert failed["entries"] == before["entries"] and failed["mime"] == before["mime"]
    assert row_count() == 3 and "Cached MIME 2" in get("#reader-body")
    assert "imap_sync_failed" in get("#sync-error") and "同步未完成" in get("#sync-guidance")
    assert boundaries.MARKER not in get(".sync-panel")
    if not get(".sync-details", "property/open"):
        click(".sync-details summary")
    capture("fetch-incomplete-cached.png")
    click(".sync-details summary")
    search("Cached")
    wait_for(lambda: row_count() == 2, "MIME body search during failure")
    click(f'.message-row[data-message-id="{ids[1]}"]')
    wait_for(lambda: "Cached MIME 1" in get("#reader-body"), "other cached body during failure")
    search("")
    wait_for(lambda: row_count() == 3, "full list during failure")
    server.fault = None
    # No button after fault removal; the same core performs its scheduled retry.
    wait_for(
        lambda: row_count() == 2 and "上次同步成功" in get("#sync-state"),
        "automatic packaged recovery",
    )
    recovered = state()
    assert {r[1] for r in recovered["entries"] if r[4]} == {1, 2}
    assert recovered["mime"] == before["mime"]
    assert all(event in recovered["events"] for event in before["events"])
    assert [(r[0], r[1], r[3]) for r in recovered["entries"]] == [
        (r[0], r[1], r[3]) for r in before["entries"]
    ]
    assert "无当前错误" in get("#sync-error")
    click(".sync-details summary")
    capture("fetch-recovered-cached.png")
    recovered_status = sync_status()
    assert recovered_status[0] == "idle" and recovered_status[2] > first[2]
    return {
        "packaged_gui": True,
        "real_account": False,
        "synthetic_loopback": True,
        "before": before,
        "failed": failed,
        "recovered": recovered,
        "error_status": first,
        "recovered_status": recovered_status,
        "automatic_retry": True,
        "mime_body_search_during_failure": True,
    }
