#!/usr/bin/env python3
"""Offline real-binary/CLI event export regression; no external server needed."""

import hashlib
import json
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", Path(__file__).with_name("heed-cli.py"))


def main():
    with tempfile.TemporaryDirectory(prefix="heed-events-") as temporary:
        database = Path(temporary) / "mail.db"

        def export(*args):
            return subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/heed-cli.py"),
                    "--db",
                    str(database),
                    "export-events",
                    *args,
                ],
                capture_output=True,
                text=True,
                timeout=30,
            )

        empty = export()
        assert empty.returncode == 0 and empty.stdout == "", empty.stderr
        fixture = Path(temporary) / "fixture.json"
        fixture.write_text(
            json.dumps(
                {
                    "account_id": "export-test",
                    "mailbox": "INBOX",
                    "uidvalidity": 1,
                    "uidnext": 2,
                    "complete": True,
                    "entries": [
                        {
                            "uid": 1,
                            "internal_date": 1700000000,
                            "sender": "private@example.test",
                            "subject": "Private subject",
                            "body": "Private body",
                            "flags": [],
                        }
                    ],
                }
            )
        )
        cli.run_core_command(cli.DEFAULT_CORE, "sync-fixture", database, fixture)
        core = cli.Core(cli.DEFAULT_CORE, database, None)
        try:
            assert "export_interactions" in core.call("hello")["capabilities"]
            entry = core.call("list_messages")["items"][0]
            for index in range(505):
                core.call(
                    "record_interaction",
                    {"entry_id": entry["id"], "kind": "shown" if index % 2 == 0 else "opened"},
                )
        finally:
            core.close()
        result = export()
        assert result.returncode == 0, result.stderr
        events = [json.loads(line) for line in result.stdout.splitlines()]
        assert len(events) == 505
        # Summarize an actual core/CLI export, not a separately invented format.
        event_file = Path(temporary) / "events.jsonl"
        event_file.write_bytes(result.stdout.encode("utf-8"))
        summary = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/summarize-events.py"),
                str(event_file),
                "--utc-offset",
                "+08:00",
            ],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert summary.returncode == 0, summary.stderr
        report = json.loads(summary.stdout)
        assert report["records"] == 505
        assert report["counts"] == {
            "shown": 253,
            "opened": 252,
            "priority_up": 0,
            "priority_down": 0,
        }
        assert (report["first_sequence"], report["last_sequence"]) == (1, 505)
        assert report["source_sha256"] == hashlib.sha256(event_file.read_bytes()).hexdigest()
        assert report["provenance"] == "not_determined"
        assert entry["id"] not in summary.stdout and "Private" not in summary.stdout
        assert [e["sequence"] for e in events] == list(range(1, 506))
        for event in events:
            assert set(event) == {"format_version", "sequence", "occurred_at", "entry_id", "kind"}
            assert event["format_version"] == 1 and event["entry_id"] == entry["id"]
            assert event["kind"] == ("shown" if event["sequence"] % 2 else "opened")
            assert event["occurred_at"] > 0
        incremental = export("--after-sequence", "500")
        assert incremental.returncode == 0, incremental.stderr
        assert [json.loads(line) for line in incremental.stdout.splitlines()] == events[500:]
        assert export().stdout == result.stdout, "export mutated or reordered events"
        invalid = export("--after-sequence", "-1")
        assert invalid.returncode != 0 and invalid.stdout == ""
        # Age only synthetic fixtures, with core stopped; product clients never write SQL.
        with sqlite3.connect(database) as connection:
            connection.execute(
                "UPDATE interaction_events SET occurred_at = 1 WHERE sequence IN (1, 2)"
            )

        def prune(*args):
            return subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/heed-cli.py"),
                    "--db",
                    str(database),
                    "prune-shown",
                    *args,
                ],
                capture_output=True,
                text=True,
                timeout=30,
            )

        preview = prune()
        assert preview.returncode == 0, preview.stderr
        assert json.loads(preview.stdout)["eligible"] == 1
        assert json.loads(preview.stdout)["deleted"] == 0
        assert len(export().stdout.splitlines()) == 505
        applied = prune("--apply")
        assert applied.returncode == 0, applied.stderr
        assert json.loads(applied.stdout)["deleted"] == 1
        remaining = [json.loads(line) for line in export().stdout.splitlines()]
        assert [e["sequence"] for e in remaining] == list(range(2, 506))
        assert remaining[0]["kind"] == "opened" and remaining[0]["occurred_at"] == 1
        pruned_export = export()
        assert pruned_export.returncode == 0, pruned_export.stderr
        pruned_bytes = pruned_export.stdout.encode("utf-8")
        event_file.write_bytes(pruned_bytes)
        pruned_summary = subprocess.run(
            [sys.executable, str(ROOT / "scripts/summarize-events.py"), str(event_file)],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert pruned_summary.returncode == 0, pruned_summary.stderr
        pruned_report = json.loads(pruned_summary.stdout)
        assert pruned_report["records"] == 504 and pruned_report["first_sequence"] == 2
        assert pruned_report["counts"]["opened"] == 252
        assert event_file.read_bytes() == pruned_bytes
        assert json.loads(prune("--apply").stdout)["deleted"] == 0
        assert prune("--keep-days", "0", "--apply").returncode != 0
        print(
            json.dumps(
                {
                    "events": 505,
                    "incremental_events": 5,
                    "stable_jsonl": True,
                    "content_fields_excluded": True,
                    "pruned_shown": 1,
                    "old_open_retained": True,
                    "aggregate_summary_verified": True,
                }
            )
        )


if __name__ == "__main__":
    main()
