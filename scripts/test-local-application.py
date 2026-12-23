#!/usr/bin/env python3
"""Offline, actual core transport contract and transaction checks. No real mail."""

import argparse
import importlib.util
import json
import os
import sqlite3
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / file)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


cli = load("local_cli", "heed-cli.py")
validation = load("local_validation", "test-agent-cli.py")
contract = json.loads((ROOT / "shared/core-protocol.json").read_text())
validation.CONTRACT = contract
methods = {m["name"]: m for m in contract["methods"]}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--core", type=Path, required=True)
    core = parser.parse_args().core.resolve()
    observed = set()
    with tempfile.TemporaryDirectory(prefix="heed-local-app-") as temp:
        folder = Path(temp)
        db = folder / "mail.db"
        fixture = folder / "fixture.json"

        def seed(epoch):
            fixture.write_text(
                json.dumps(
                    dict(
                        account_id="a",
                        mailbox="INBOX",
                        uidvalidity=epoch,
                        uidnext=3,
                        complete=True,
                        entries=[
                            dict(
                                uid=i,
                                internal_date=100 + i,
                                sender="local@example.test",
                                subject="private test subject",
                                body="cached body",
                            )
                            for i in (1, 2)
                        ],
                    )
                )
            )
            result = subprocess.run(
                [str(core), "sync-fixture", str(db), str(fixture)], capture_output=True, timeout=30
            )
            assert result.returncode == 0, result.stderr

        seed(1)
        process = cli.Core(core, db, None)

        def call(method, params=None):
            value = process.call(method, params)
            if "outputSchema" in methods[method]:
                validation.check_schema(value, methods[method]["outputSchema"])
            observed.add(method)
            return value

        def reject(method, params, code="INVALID_ARGUMENT"):
            try:
                call(method, params)
                raise AssertionError(("accepted invalid input", method, params))
            except cli.CoreError as error:
                assert error.code == code, (method, error.code, str(error))
                assert error.retryable is False
                assert error.suggested_action
                assert "private test subject" not in str(error)

        try:
            page = call("list_messages", {"limit": 1})
            entry = page["items"][0]["id"]
            call("list_messages", {"cursor": page["next_cursor"]})
            call("list_priority")
            call("search", {"query": "private"})
            call("get_sync_status", {"account_id": "a", "mailbox": "INBOX"})
            call("get_operation", {"command_id": "missing"})
            call("get_entry_operation", {"id": entry})
            call("get_submission", {"command_id": "missing"})
            # Every local method rejects unknown keys. These requests reach the
            # actual published binary rather than a duplicated request parser.
            good = {
                "list_messages": {},
                "list_priority": {},
                "search": {"query": "x"},
                "get_changes": {},
                "get_sync_status": {"account_id": "a", "mailbox": "INBOX"},
                "prune_shown_events": {},
                "export_interactions": {},
                "record_interaction": {"entry_id": entry, "kind": "shown"},
                "set_seen": {"entry_id": entry, "command_id": "bad", "seen": True},
                "get_operation": {"command_id": "c"},
                "get_entry_operation": {"id": entry},
                "prepare_submission": {
                    "command_id": "bad",
                    "account_id": "a",
                    "from": "from@example.test",
                    "to": ["to@example.test"],
                    "subject": "draft",
                    "body": "text",
                },
                "get_submission": {"command_id": "c"},
                "backup_database": {},
                "hello": {},
                "sync_now": {},
                "cancel_remote_work": {},
            }
            for method, params in good.items():
                reject(method, {**params, "unexpected": True})
            for method, params in [
                ("list_messages", {"cursor": "garbage"}),
                ("list_messages", {"limit": 0}),
                ("list_priority", {"cursor": "c:garbage"}),
                ("get_changes", {"after_sequence": -1}),
                ("export_interactions", {"limit": 501}),
                ("record_interaction", {"entry_id": entry, "kind": "send"}),
                ("get_operation", {"command_id": "x" * 129}),
                ("prune_shown_events", {"keep_days": 0}),
            ]:
                reject(
                    method,
                    params,
                    "CURSOR_STALE" if method == "list_priority" else "INVALID_ARGUMENT",
                )
            reject("record_interaction", {"entry_id": "missing", "kind": "opened"}, "NOT_FOUND")
            reject("sync_now", {}, "ONLINE_REQUIRED")
            reject("cancel_remote_work", {}, "ONLINE_REQUIRED")
            baseline = call("get_changes")
            for kind in ["shown", "opened", "priority_up", "priority_down"]:
                call("record_interaction", {"entry_id": entry, "kind": kind})
            assert call("list_messages")["items"][0]["flags"] == []
            events = call("export_interactions")
            assert len(events["items"]) == 4
            assert "private test subject" not in json.dumps(events)
            preview = call("prune_shown_events")
            assert preview["dry_run"] and preview["deleted"] == 0
            command = {"command_id": "seen-c", "entry_id": entry, "seen": True}
            queued = call("set_seen", command)
            assert call("set_seen", command) == queued
            reject("set_seen", {**command, "seen": False}, "IDEMPOTENCY_CONFLICT")
            assert call("get_operation", {"command_id": "seen-c"}) == queued
            draft = good["prepare_submission"] | {"command_id": "draft-c"}
            prepared = call("prepare_submission", draft)
            assert call("prepare_submission", draft) == prepared
            reject("prepare_submission", draft | {"body": "different"}, "IDEMPOTENCY_CONFLICT")
            assert call("get_submission", {"command_id": "draft-c"}) == prepared
            assert len(call("get_changes")) == len(baseline) + 6  # four events + two intents
            backup = Path(call("backup_database")["backup"])
            assert backup.exists() and not list(backup.parent.glob("*.part"))
            with sqlite3.connect(backup) as snapshot:
                assert snapshot.execute("pragma integrity_check").fetchone()[0] == "ok"
                assert snapshot.execute("select count(*) from operation_outbox").fetchone()[0] == 1
                assert (
                    snapshot.execute("select count(*) from submission_payload").fetchone()[0] == 1
                )
                frozen = snapshot.execute("select raw_mime from submission_payload").fetchone()[0]
            if os.name == "posix":
                assert (backup.stat().st_mode & 0o777) == 0o600
        finally:
            process.close()
        draft_path = folder / "draft.json"
        draft_path.write_text(json.dumps(draft))
        replay = subprocess.run(
            [str(core), "prepare-mail", str(db), str(draft_path)],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert replay.returncode == 0 and json.loads(replay.stdout) == prepared, replay
        # The user-facing CLI must retain the same recovery fields as the raw RPC.
        conflict = subprocess.run(
            [
                "python3",
                str(ROOT / "scripts/heed-cli.py"),
                "--core",
                str(core),
                "--db",
                str(db),
                "unseen",
                entry,
                "--command-id",
                "seen-c",
            ],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert conflict.returncode != 0 and conflict.stdout == "", conflict
        failure = json.loads(conflict.stderr)["error"]
        assert failure["code"] == "IDEMPOTENCY_CONFLICT" and failure["retryable"] is False, failure
        assert failure["suggested_action"]
        # Simulate process death after the remote operation began. Reopening and
        # replaying the same local intent must return its receipt without requeue.
        with sqlite3.connect(db) as source:
            source.execute("update operation_outbox set status='outcome_unknown'")
            source.execute(
                "update submissions set status='outcome_unknown',sent_copy_status='outcome_unknown'"
            )
        seed(2)  # old entry/UIDVALIDITY is now historical
        process = cli.Core(core, db, None)
        try:
            assert call("set_seen", command)["status"] == "outcome_unknown"
            reject("set_seen", command | {"command_id": "new-stale"}, "ENTRY_STALE")
            assert call("prepare_submission", draft)["status"] == "outcome_unknown"
            saved = Path(call("backup_database")["backup"])
            with sqlite3.connect(saved) as snapshot:
                assert (
                    snapshot.execute("select status from operation_outbox").fetchone()[0]
                    == "outcome_unknown"
                )
                assert (
                    snapshot.execute("select status from submissions").fetchone()[0]
                    == "outcome_unknown"
                )
                assert (
                    snapshot.execute("select raw_mime from submission_payload").fetchone()[0]
                    == frozen
                )
                assert (
                    snapshot.execute("select count(*) from interaction_events").fetchone()[0] == 4
                )
        finally:
            process.close()
        expected = {m["name"] for m in contract["methods"] if m.get("application_local")}
        assert expected <= observed, expected - observed
    print(
        json.dumps(
            {
                "verified": True,
                "local_methods": sorted(expected),
                "checks": [
                    "strict RPC schemas",
                    "idempotent atomic intents",
                    "unknown-result receipts",
                    "UIDVALIDITY fence",
                    "WAL snapshots",
                    "frozen MIME payload",
                    "redacted event export",
                    "no network configuration",
                ],
            }
        )
    )


if __name__ == "__main__":
    main()
