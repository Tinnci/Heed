#!/usr/bin/env python3
"""Reject cross-profile evidence using real isolated core databases and synthetic process records."""

import argparse
import json
import ntpath
import sqlite3
import subprocess
import tempfile
import unittest
from contextlib import closing
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script
from windows_profile_switch_state import snapshot_data, validate_profile_switch

ROOT = Path(__file__).resolve().parent.parent
gui = load_script("gui", ROOT / "scripts/test-windows-profile-gui.py")

parser = argparse.ArgumentParser()
parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
args = parser.parse_args()


class ProfileSwitch(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="heed-switch-state-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.names = ["Heed profile 资料", "Heed sibling 资料"]
        self.reports = []
        for index, name in enumerate(self.names):
            profile = self.root / name
            profile.mkdir()
            # Fixed, hashed inputs are consumed by both native Python and Rust.
            # This also avoids environment-specific cross-process file transforms
            # observed for Python-written fixtures on the Windows validation host.
            input_path = (
                ROOT
                / "scripts/fixtures"
                / ("profile-switch-sibling.json" if index else "profile-switch-primary.json")
            )
            fixture = json.loads(input_path.read_text(encoding="utf-8"))
            (profile / "imap.json").write_text(
                json.dumps({"account_id": fixture["account_id"]}), encoding="utf-8"
            )
            database = profile / "heed.db"
            gui.package_check.cli.run_core_command(args.core, "sync-fixture", database, input_path)
            core = gui.package_check.cli.Core(args.core, database, None)
            try:
                entry = next(
                    item
                    for item in core.call("list_messages")["items"]
                    if item["subject"] in ["Package probe", "Sibling probe"]
                )
                core.call(
                    "set_seen",
                    {"command_id": f"command-{index}", "entry_id": entry["id"], "seen": True},
                )
                core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
                events = core.call("export_interactions")["items"]
                backup = core.call("backup_database")["backup"]
            finally:
                core.close()
            export = profile / "exports/events.jsonl"
            export.parent.mkdir()
            export.write_text(
                "".join(json.dumps(event) + "\n" for event in events), encoding="utf-8"
            )
            self.reports.append({"backup": backup, "export": str(export)})
        a, b = [self.root / name for name in self.names]
        self.state = {
            **self.reports[1],
            "initial_marker": None,
            "initial_preference": "system",
            "reopened_marker": "sibling-profile",
            "reopened_preference": "light",
            "primary_marker_restored": True,
            "primary_before_sibling": snapshot_data(a),
            "primary_after_sibling": snapshot_data(a),
            "sibling_before_primary": snapshot_data(b),
            "sibling_after_primary": snapshot_data(b),
        }
        observations = []
        for pid, profile in enumerate([a, b, b, a], 10):
            observations.append(
                {
                    "desktop_pid": pid,
                    "profile_directory": str(profile),
                    "native_processes": {
                        "core": {
                            "Arguments": [
                                "core",
                                "serve",
                                str(profile / "heed.db"),
                                str(profile / "imap.json"),
                            ]
                        },
                        "webview": {
                            "Arguments": ["--user-data-dir=" + str(profile / "webview/EBWebView")]
                        },
                    },
                }
            )
        self.report = {
            "two_profiles": self.state,
            "completed": ["two_profile_isolation"],
            "runner_launches": 4,
            "process_observations": observations,
            "normal_closes": [
                {
                    "desktop_pid": o["desktop_pid"],
                    "exited": True,
                    "request": {"requested": True, "forced": False},
                }
                for o in observations
            ],
        }

    def validate(self):
        return validate_profile_switch(self.root, self.report)

    def refresh_sibling_snapshot(self):
        value = snapshot_data(self.root / self.names[1])
        self.state.update(sibling_before_primary=value, sibling_after_primary=value)

    def test_two_real_databases_backups_and_events_pass(self):
        self.assertTrue(self.validate()["two_profile_persistence_verified"])
        for name, evidence in zip(self.names, self.reports, strict=True):
            self.assertTrue(
                gui.validate_state(self.root, evidence, name)["same_pending_identity_after_reopen"]
            )

    def test_entrypoint_compares_files_before_sqlite_verifier_creates_wal(self):
        self.report.update(self.reports[0])
        result = gui.validate_persisted_state(self.root, self.report, "two-profiles")
        self.assertTrue(result["two_profile_persistence_verified"])
        self.assertTrue(result["sibling_state"]["same_pending_identity_after_reopen"])

    def test_missing_visit_or_reused_host_rejected(self):
        original = deepcopy(self.report["process_observations"])
        self.report["process_observations"] = original[:-1]
        with self.assertRaises(AssertionError):
            self.validate()
        self.report["process_observations"] = original
        original[-1]["desktop_pid"] = original[0]["desktop_pid"]
        with self.assertRaises(AssertionError):
            self.validate()

    def test_duplicate_close_cannot_stand_in_for_another_profile_host(self):
        self.report["normal_closes"][-1] = deepcopy(self.report["normal_closes"][0])
        with self.assertRaises(AssertionError):
            self.validate()

    def test_other_profile_core_or_browser_rejected(self):
        for component in ["core", "webview"]:
            with self.subTest(component=component):
                saved = deepcopy(
                    self.report["process_observations"][1]["native_processes"][component]
                )
                self.report["process_observations"][1]["native_processes"][component] = deepcopy(
                    self.report["process_observations"][0]["native_processes"][component]
                )
                with self.assertRaises(AssertionError):
                    self.validate()
                self.report["process_observations"][1]["native_processes"][component] = saved

    def test_primary_marker_or_preference_leak_rejected(self):
        for field, value in [
            ("initial_marker", "selected-profile"),
            ("initial_preference", "dark"),
            ("reopened_marker", None),
        ]:
            with self.subTest(field=field):
                before = self.state[field]
                self.state[field] = value
                with self.assertRaises(AssertionError):
                    self.validate()
                self.state[field] = before

    def test_inactive_primary_change_rejected(self):
        self.state["primary_after_sibling"]["heed.db"] = "changed"
        with self.assertRaises(AssertionError):
            self.validate()

    def test_actual_sibling_change_rejected(self):
        (self.root / self.names[1] / "unexpected-file").touch()
        with self.assertRaises(AssertionError):
            self.validate()

    def test_matching_pending_command_across_profiles_rejected(self):
        with closing(sqlite3.connect(self.root / self.names[1] / "heed.db")) as connection:
            connection.execute("UPDATE operation_outbox SET command_id='command-0'")
            connection.commit()
        self.refresh_sibling_snapshot()
        with self.assertRaises(AssertionError):
            self.validate()

    def test_primary_content_in_sibling_rejected(self):
        with closing(sqlite3.connect(self.root / self.names[1] / "heed.db")) as connection:
            connection.execute("UPDATE mailbox_entries SET subject='Package probe'")
            connection.commit()
        self.refresh_sibling_snapshot()
        with self.assertRaises(AssertionError):
            self.validate()

    def test_sibling_config_for_primary_account_rejected(self):
        (self.root / self.names[1] / "imap.json").write_text('{"account_id":"synthetic"}')
        self.refresh_sibling_snapshot()
        with self.assertRaises(AssertionError):
            self.validate()


class CleanupScope(unittest.TestCase):
    def test_both_exact_webview_directories_but_not_similar_paths_are_owned(self):
        root = Path(r"C:\owned")
        processes = []
        for name in ["Heed profile 资料", "Heed sibling 资料", "Heed sibling 资料-other"]:
            directory = ntpath.join(str(root), name, "webview", "EBWebView")
            processes.append(
                {
                    "Name": "msedgewebview2.exe",
                    "ExecutablePath": r"C:\runtime\msedgewebview2.exe",
                    "Arguments": ["--user-data-dir=" + directory],
                }
            )
        processes.append({**processes[1], "Arguments": ["--other=" + processes[1]["Arguments"][0]]})
        result = subprocess.CompletedProcess(
            [], 0, json.dumps({"processes": processes}).encode(), b""
        )
        with patch.object(gui.subprocess, "run", return_value=result):
            self.assertEqual(gui.observe_owned(root), processes[:2])


if __name__ == "__main__":
    unittest.main(argv=[__file__])
