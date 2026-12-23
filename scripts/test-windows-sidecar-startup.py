#!/usr/bin/env python3
"""Missing-sidecar probe counterexamples, using only disposable files and process doubles."""

import json
import subprocess
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

startup = load_script("startup", Path(__file__).with_name("test-windows-profile-startup.py"))
sidecar = startup.sidecar


class Session:
    def __init__(self, *args):
        pass

    def close(self):
        pass

    def call(self, method, params=None):
        return {
            "list_messages": {"items": [{"id": "entry"}]},
            "set_seen": {},
            "record_interaction": {},
            "get_message": {"id": "entry", "body": "cached"},
            "get_operation": {
                "command_id": "missing-sidecar-seen",
                "id": "operation",
                "status": "pending",
            },
            "export_interactions": {"items": [{"kind": "opened", "sequence": 1}]},
            "search": [{"id": "entry"}],
        }[method]


class Worker(unittest.TestCase):
    def exercise(self, fault=None):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "root"
            root.mkdir()
            artifacts = Path(temporary) / "artifacts"
            artifacts.mkdir()
            (root / ".owned-startup-profile").touch()
            core = root / "heed-core.exe"
            core.write_bytes(b"synthetic-core")

            def seed(binary, command, database, fixture):
                database.write_bytes(b"synthetic-db")

            class Process:
                pid = 999999
                returncode = 0 if fault == "wrong-exit" else 101

                def communicate(self, timeout):
                    if fault == "timeout":
                        raise subprocess.TimeoutExpired(
                            "owned-host", timeout, output=b"partial out", stderr=b"partial err"
                        )
                    if fault == "mail-changed":
                        (root / "Heed profile 资料" / "heed.db").write_bytes(b"changed")
                    if fault == "saved-changed":
                        (root / "owned-sidecar.saved").write_bytes(b"changed")
                    return (
                        b"",
                        b"other failure"
                        if fault == "diagnostic"
                        else b"Failed to setup app: error encountered during setup hook: os error 2",
                    )

            with (
                patch.object(
                    sidecar.subprocess,
                    "Popen",
                    side_effect=OSError("spawn failed") if fault == "spawn" else None,
                    return_value=Process(),
                ),
                patch.object(startup.gui.package_check.cli, "run_core_command", side_effect=seed),
                patch.object(startup.gui.package_check.cli, "Core", Session),
                patch.object(startup, "finish", return_value=True) as finish,
                patch.object(
                    startup,
                    "observe",
                    return_value=[{"ProcessId": 999999}] if fault == "orphan" else [],
                ),
                patch.object(
                    startup.gui,
                    "cleanup_processes",
                    side_effect=RuntimeError("exit unknown") if fault == "cleanup" else None,
                    return_value=True,
                ),
                patch.object(sidecar.time, "monotonic", side_effect=[0, 11]),
            ):
                code = sidecar.worker(root, artifacts, startup)
            report = json.loads((artifacts / "cases-report.json").read_text())
            self.assertEqual(code, 1 if fault else 0)
            self.assertEqual(report["passed"], not fault)
            if fault not in ("saved-changed", "cleanup"):
                self.assertEqual(core.read_bytes(), b"synthetic-core")
                self.assertFalse((root / "owned-sidecar.saved").exists())
            else:
                self.assertFalse(core.exists())
                self.assertTrue((root / "owned-sidecar.saved").exists())
            if fault == "timeout":
                self.assertEqual(
                    (artifacts / "missing-sidecar.stdout.log").read_bytes(), b"partial out"
                )
                self.assertEqual(
                    (artifacts / "missing-sidecar.stderr.log").read_bytes(), b"partial err"
                )
                finish.assert_called_once()
            return report

    def test_success_requires_automatic_exit_preserved_mail_and_restored_core(self):
        self.exercise()

    def test_success_exit_cannot_pass(self):
        self.exercise("wrong-exit")

    def test_other_diagnostic_cannot_pass(self):
        self.exercise("diagnostic")

    def test_changed_mail_cannot_pass(self):
        self.exercise("mail-changed")

    def test_orphan_cannot_be_hidden_by_final_forced_cleanup(self):
        self.exercise("orphan")

    def test_changed_saved_binary_cannot_be_restored(self):
        self.exercise("saved-changed")

    def test_timeout_keeps_output_and_restores_after_cleanup(self):
        self.exercise("timeout")

    def test_spawn_failure_restores_original_sidecar(self):
        self.exercise("spawn")

    def test_uncertain_cleanup_does_not_restore_an_executable(self):
        self.exercise("cleanup")

    def test_summary_rejects_missing_restoration_or_changed_state(self):
        report = self.exercise()
        watcher = {
            "passed": True,
            "worker_exit_code": 0,
            "completed": ["default_directory_watchers", "startup_cases"],
            "default_change_notifications": 0,
            "default_watcher_error": None,
        }
        startup.validate_results(watcher, report, "missing-sidecar")
        for key, value in [
            ("sidecar_restored", False),
            ("same_state_after_restore", False),
            ("remaining_after_exit", [{}]),
            ("state_after_restore", {}),
            ("scenario", "invalid-profile"),
        ]:
            bad = deepcopy(report)
            bad[key] = value
            with self.subTest(key=key), self.assertRaises(AssertionError):
                startup.validate_results(watcher, bad, "missing-sidecar")
        watcher["default_change_notifications"] = 1
        with self.assertRaises(AssertionError):
            startup.validate_results(watcher, report, "missing-sidecar")

    def test_existing_replacement_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            core = root / "core"
            core.write_bytes(b"existing")
            saved = root / "saved"
            saved.write_bytes(b"original")
            with self.assertRaises(AssertionError):
                sidecar.restore_sidecar(
                    core,
                    saved,
                    startup.gui.package_check.digest(saved),
                    startup.gui.package_check.digest,
                )
            self.assertEqual(core.read_bytes(), b"existing")
            self.assertEqual(saved.read_bytes(), b"original")

    def test_missing_marker_is_rejected_before_changes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with self.assertRaises(AssertionError):
                sidecar.worker(root, root, startup)
            self.assertEqual(list(root.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
