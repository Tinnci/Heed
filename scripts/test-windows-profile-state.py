#!/usr/bin/env python3
"""Verify the GUI evidence checker rejects changed identities and corrupt exports."""

import argparse
import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
gui_check = load_script("gui_check", ROOT / "scripts/test-windows-profile-gui.py")
cli = gui_check.package_check.cli
parser = argparse.ArgumentParser()
parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
args = parser.parse_args()


class StateChecks(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="heed-gui-state-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        profile = self.root / "Heed profile 资料"
        profile.mkdir()
        self.database = profile / "heed.db"
        cli.run_core_command(
            args.core,
            "sync-fixture",
            self.database,
            ROOT / "core/tests/fixtures/package-mailbox.json",
        )
        core = cli.Core(args.core, self.database, None)
        try:
            entry = core.call("list_messages")["items"][0]
            core.call(
                "set_seen", {"command_id": "state-check", "entry_id": entry["id"], "seen": True}
            )
            core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
            events = core.call("export_interactions")["items"]
            backup = core.call("backup_database")["backup"]
        finally:
            core.close()
        self.exported = profile / "exports/events.jsonl"
        self.exported.parent.mkdir()
        self.exported.write_text("".join(json.dumps(event) + "\n" for event in events))
        self.gui = {"backup": backup, "export": str(self.exported)}

    def test_real_core_backup_and_export_are_accepted(self):
        self.assertTrue(
            gui_check.validate_state(self.root, self.gui)["same_pending_identity_after_reopen"]
        )

    def test_changed_pending_command_identity_is_rejected(self):
        with closing(sqlite3.connect(self.database)) as connection:
            connection.execute("UPDATE operation_outbox SET command_id='different-command'")
            connection.commit()
        with self.assertRaises(AssertionError):
            gui_check.validate_state(self.root, self.gui)

    def test_changed_event_identity_is_rejected(self):
        event = json.loads(self.exported.read_text())
        event["entry_id"] = "different-entry"
        self.exported.write_text(json.dumps(event) + "\n")
        with self.assertRaises(AssertionError):
            gui_check.validate_state(self.root, self.gui)

    def test_duplicate_export_is_rejected(self):
        self.exported.write_text(self.exported.read_text() * 2)
        with self.assertRaises(AssertionError):
            gui_check.validate_state(self.root, self.gui)


if __name__ == "__main__":
    unittest.main(argv=[__file__])
