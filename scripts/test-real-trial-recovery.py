#!/usr/bin/env python3
"""Offline guardrails for real-trial recovery; no account, credentials or network."""

import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from real_trial_recovery import export_events, offline_trial, save_journal


class RecoveryTest(unittest.TestCase):
    def test_journal_never_replaces_unreviewed_first_run(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            save_journal(root, {"offline_requested": True}, first=True)
            self.assertEqual((root / "offline-recovery.json").stat().st_mode & 0o777, 0o600)
            with self.assertRaisesRegex(RuntimeError, "recovery_journal_already_exists"):
                save_journal(root, {}, first=True)
            self.assertTrue(
                json.loads((root / "offline-recovery.json").read_text())["offline_requested"]
            )

    def test_lost_offline_receipt_stops_before_gui(self):
        record = {
            "offline_requested": True,
            "offline_completed": False,
            "restore_requested": False,
            "entry_id": "one",
            "original_seen": False,
        }
        with patch("real_trial_recovery.load_trial", return_value=record):
            with self.assertRaisesRegex(RuntimeError, "recovery_submission_receipt_unknown"):
                offline_trial(
                    None,
                    None,
                    {},
                    get=None,
                    click=None,
                    fill=None,
                    execute=None,
                    wait=None,
                    capture=None,
                    restart=None,
                )

    def test_unknown_offline_operation_is_never_resubmitted(self):
        record = {
            "offline_requested": True,
            "offline_completed": False,
            "restore_requested": False,
            "entry_id": "one",
            "original_seen": False,
            "operation_id": "operation",
        }
        with (
            patch("real_trial_recovery.load_trial", return_value=record),
            patch("real_trial_recovery.rows", return_value=[("one", "seen", "outcome_unknown")]),
        ):
            with self.assertRaisesRegex(
                RuntimeError, "recovery_resume_requires_same_pending_operation"
            ):
                offline_trial(
                    None,
                    None,
                    {},
                    get=None,
                    click=None,
                    fill=None,
                    execute=None,
                    wait=None,
                    capture=None,
                    restart=None,
                )

    def export_fixture(self, *, concurrent=False, truncated=False, mismatched=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            database = root / "heed.db"
            with closing(sqlite3.connect(database)) as db:
                db.executescript("""CREATE TABLE interaction_events(sequence INTEGER, occurred_at INTEGER, entry_id TEXT, kind TEXT);
                    INSERT INTO interaction_events VALUES(1,1790582400000,'one','opened');
                    INSERT INTO interaction_events VALUES(2,1790582400001,'two','shown');""")
                db.commit()
            (root / "exports").mkdir()
            target = root / "exports/events-fixture.jsonl"
            events = [
                {
                    "format_version": 1,
                    "sequence": i,
                    "occurred_at": 1790582399999 + i,
                    "entry_id": entry,
                    "kind": kind,
                }
                for i, entry, kind in [(1, "one", "opened"), (2, "two", "shown")]
            ]
            if truncated:
                events.pop()
            if mismatched:
                events[0]["entry_id"] = "wrong"
            target.write_text("".join(json.dumps(event) + "\n" for event in events))
            target.chmod(0o600)

            def click(selector):
                if selector == "#export-start" and concurrent:
                    with closing(sqlite3.connect(database)) as db:
                        db.execute(
                            "INSERT INTO interaction_events VALUES(3,1790582400002,'three','shown')"
                        )
                        db.commit()

            def get(selector, field=None):
                return {
                    "#event-export-section": True,
                    "#export-message": "已导出 2 条事件。",
                    "#export-path": str(target),
                }[selector]

            report = {}
            export_events(
                database,
                report,
                get=get,
                click=click,
                wait=lambda action, code: action(),
                capture=lambda name: None,
            )
            self.assertEqual(
                report["event_export"]["events_appended_after_snapshot"], int(concurrent)
            )
            self.assertNotIn("entry_id", json.dumps(report))
            self.assertTrue(report["event_export"]["covers_preexisting_events"])

    def test_full_export_matches_database(self):
        self.export_fixture()

    def test_new_events_after_snapshot_are_reported_not_misclassified(self):
        self.export_fixture(concurrent=True)

    def test_valid_but_truncated_prefix_is_not_full_export(self):
        with self.assertRaisesRegex(RuntimeError, "recovery_export_missing_preexisting_events"):
            self.export_fixture(truncated=True)

    def test_valid_json_with_wrong_identity_fails_database_comparison(self):
        with self.assertRaisesRegex(RuntimeError, "recovery_export_database_mismatch"):
            self.export_fixture(mismatched=True)


if __name__ == "__main__":
    unittest.main()
