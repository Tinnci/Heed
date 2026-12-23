#!/usr/bin/env python3
"""Real local core fixtures test evidence rejection; no GUI, vault or network."""

import argparse
import hashlib
import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from script_modules import load_script
from windows_password_state import validate_recovery_state

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")
parser = argparse.ArgumentParser()
parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
args = parser.parse_args()


class StateChecks(unittest.TestCase):
    correction = False

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="heed-password-state-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.profile = self.root / "Heed profile 资料"
        self.profile.mkdir()
        self.database = self.profile / "heed.db"
        fixture = json.loads((ROOT / "core/tests/fixtures/package-mailbox.json").read_text())
        fixture["entries"][0].update(subject="Online GUI probe", body="Fetched network body")
        source = self.root / "fixture.json"
        source.write_text(json.dumps(fixture))
        cli.run_core_command(args.core, "sync-fixture", self.database, source)
        core = cli.Core(args.core, self.database, None)
        try:
            entry = core.call("list_messages")["items"][0]
            core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
            core.call(
                "set_seen",
                {"command_id": "recovery-original", "entry_id": entry["id"], "seen": True},
            )
            pending = core.call("backup_database")["backup"]
        finally:
            core.close()
        rejected = None
        if self.correction:
            self.mutate(
                "INSERT INTO sync_status(account_id,mailbox,phase,error_code) VALUES('package-test','INBOX','error','imap_login_rejected')"
            )
            core = cli.Core(args.core, self.database, None)
            try:
                core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
                rejected = core.call("backup_database")["backup"]
            finally:
                core.close()
        # Checker fixture only: this SQL does not claim actual remote confirmation.
        self.mutate("UPDATE operation_outbox SET status='remote_confirmed'")
        fixture["entries"].append(
            {
                "uid": 2,
                "internal_date": 1700000001,
                "sender": "test@example.test",
                "subject": "New arrival probe",
                "body": None,
                "flags": [],
            }
        )
        fixture["uidnext"] = 3
        fixture["entries"][0]["flags"] = ["\\Seen"]
        source.write_text(json.dumps(fixture))
        cli.run_core_command(args.core, "sync-fixture", self.database, source)
        core = cli.Core(args.core, self.database, None)
        try:
            core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
            events = core.call("export_interactions")["items"]
            final = core.call("backup_database")["backup"]
        finally:
            core.close()
        self.exported = self.profile / "exports/events.jsonl"
        self.exported.parent.mkdir()
        self.exported.write_text("".join(json.dumps(e) + "\n" for e in events))
        self.config = self.profile / "imap.json"
        self.config.write_text(
            json.dumps(
                {
                    "account_id": "package-test",
                    "host": "127.0.0.1",
                    "port": 3143,
                    "username": "heed",
                    "mailbox": "INBOX",
                    "transport": "local_plaintext",
                }
            )
        )
        self.report = {
            "pending_backup": pending,
            "backup": final,
            "export": str(self.exported),
            "config_before_sha256": hashlib.sha256(self.config.read_bytes()).hexdigest(),
        }
        if self.correction:
            self.report.update(scenario="password-correction", rejected_backup=rejected)

    def mutate(self, sql):
        with closing(sqlite3.connect(self.database)) as db:
            db.execute(sql)
            db.commit()

    def validate(self):
        return validate_recovery_state(self.root, self.report, "package-test", "INBOX", 3143)

    def test_expected_state_transition_preserves_original_identity(self):
        self.assertTrue(self.validate()["pending_to_confirmed_identity_preserved"])

    def test_replaced_command_is_rejected(self):
        self.mutate("UPDATE operation_outbox SET command_id='replacement'")
        with self.assertRaises(AssertionError):
            self.validate()

    def test_pending_after_recovery_is_rejected(self):
        self.mutate("UPDATE operation_outbox SET status='pending'")
        with self.assertRaises(AssertionError):
            self.validate()

    def test_lost_cached_body_is_rejected(self):
        self.mutate("UPDATE mailbox_entries SET body=NULL WHERE subject='Online GUI probe'")
        with self.assertRaises(AssertionError):
            self.validate()

    def test_config_rewrite_is_rejected_even_when_values_match(self):
        self.config.write_bytes(self.config.read_bytes() + b"\n")
        with self.assertRaises(AssertionError):
            self.validate()

    def test_lost_original_event_is_rejected(self):
        self.mutate("DELETE FROM interaction_events WHERE sequence=1")
        with self.assertRaises((AssertionError, KeyError)):
            self.validate()

    def test_duplicate_export_is_rejected(self):
        self.exported.write_text(self.exported.read_text() * 2)
        with self.assertRaises(AssertionError):
            self.validate()


class CorrectionChecks(StateChecks):
    correction = True

    def corrupt_rejected(self, sql):
        with closing(sqlite3.connect(self.report["rejected_backup"])) as db:
            db.execute(sql)
            db.commit()
        with self.assertRaises(AssertionError):
            self.validate()

    def test_generic_sync_error_is_not_login_rejection(self):
        self.corrupt_rejected("UPDATE sync_status SET error_code='imap_sync_failed'")

    def test_early_remote_confirmation_is_rejected(self):
        self.corrupt_rejected("UPDATE operation_outbox SET status='remote_confirmed'")

    def test_replaced_pending_command_at_rejection_is_rejected(self):
        self.corrupt_rejected("UPDATE operation_outbox SET command_id='another'")

    def test_missing_cached_body_at_rejection_is_rejected(self):
        self.corrupt_rejected("UPDATE mailbox_entries SET body=NULL")

    def test_missing_rejection_backup_is_rejected(self):
        del self.report["rejected_backup"]
        with self.assertRaises(KeyError):
            self.validate()


if __name__ == "__main__":
    unittest.main(argv=[__file__])
