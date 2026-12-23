#!/usr/bin/env python3
"""Startup-runner counterexamples; synthetic files/processes only, no Windows app."""

import contextlib
import io
import json
import subprocess
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

startup = load_script("startup", Path(__file__).with_name("test-windows-profile-startup.py"))


class Process:
    pid = 999999
    returncode = 2

    def poll(self):
        return self.returncode

    def wait(self, timeout):
        return self.returncode


class StartupWorker(unittest.TestCase):
    def exercise(self, fault=None):
        with tempfile.TemporaryDirectory(prefix="heed-startup-fault-") as temporary:
            root = Path(temporary) / "root"
            root.mkdir()
            (root / ".owned-startup-profile").touch()
            artifacts = Path(temporary) / "artifacts"
            artifacts.mkdir()
            values = []
            processes = []
            acl_calls = []

            def acl(root, artifacts, kind, mode, original_sddl=None):
                acl_calls.append((kind, mode))
                if fault == "acl-acquire" and mode == "acquire":
                    raise RuntimeError("denial could not be established")
                if fault == "acl-restore" and mode == "restore":
                    raise RuntimeError("DACL restoration failed")
                return (
                    {
                        "kind": kind,
                        "denied": True,
                        "original_sddl": "original",
                        "applied_sddl": "denied",
                    }
                    if mode == "acquire"
                    else {
                        "kind": kind,
                        "restored": True,
                        "equivalent": True,
                        "original_sddl": original_sddl,
                        "sddl": original_sddl,
                    }
                )

            def spawn(*args, **kwargs):
                value = kwargs["env"]["HEED_PROFILE_DIR"]
                values.append(value)
                process = Process()
                processes.append(process)

                def communicate(timeout):
                    if fault == "timeout" or fault == "acl-timeout" and len(values) == 10:
                        process.returncode = None
                        raise subprocess.TimeoutExpired(
                            "owned-desktop", 15, output=b"partial out", stderr=b"partial err"
                        )
                    if fault == "wrong-exit":
                        process.returncode = 0
                    if fault == "changed-sentinel":
                        (root / "startup cases 资料" / "regular-file").write_bytes(b"changed")
                    if fault == "new-database":
                        (root / "heed.db").touch()
                    if fault == "missing-diagnostic":
                        return b"", b"other failure"
                    text = (
                        "valid Unicode"
                        if "\ud800" in value
                        else "nonempty absolute path"
                        if len(values) <= 5
                        else "could not be prepared"
                    )
                    if len(values) >= 10 and fault != "acl-diagnostic":
                        text += " (os error 5)"
                    return b"", ("HEED_PROFILE_DIR " + text).encode()

                process.communicate = communicate
                return process

            def kill(*args, **kwargs):
                processes[-1].returncode = 1
                return subprocess.CompletedProcess(args, 0)

            with (
                patch.object(startup.subprocess, "Popen", side_effect=spawn),
                patch.object(startup.subprocess, "run", side_effect=kill),
                patch.object(startup, "denial_acl", side_effect=acl),
                patch.object(
                    startup,
                    "observe",
                    return_value=[{"ProcessId": 123}] if fault == "orphan" else [],
                ),
            ):
                code = startup.worker(root, artifacts)
            result = json.loads((artifacts / "cases-report.json").read_text(encoding="utf-8"))
            self.assertEqual(code, 1 if fault else 0)
            if fault:
                self.assertFalse(result["passed"])
                self.assertEqual(
                    len(result["cases"]),
                    10 if fault.startswith("acl-") else 1,
                    "stop on the first unsafe case",
                )
            else:
                self.assertEqual(len(values), 11)
                self.assertIn(
                    "\ud800", values[5], "wide input must not be normalized by the harness"
                )
            if fault in ("timeout", "acl-timeout"):
                self.assertEqual(
                    (
                        artifacts
                        / (
                            "parent_denied.stdout.log"
                            if fault == "acl-timeout"
                            else "empty.stdout.log"
                        )
                    ).read_bytes(),
                    b"partial out",
                )
                self.assertTrue(result["failures"][0]["timed_out"])
                self.assertIsNotNone(processes[-1].returncode)
            if fault == "acl-acquire":
                self.assertEqual(len(values), 9, "do not launch if ACL setup fails")
            elif fault and fault.startswith("acl-"):
                self.assertEqual(
                    acl_calls, [("parent_denied", "acquire"), ("parent_denied", "restore")]
                )
            elif not fault:
                self.assertEqual(
                    acl_calls,
                    [
                        (kind, mode)
                        for kind in startup.DENIED_CASES
                        for mode in ["acquire", "restore"]
                    ],
                )
            return result

    def test_full_case_list_preserves_invalid_unicode_and_files(self):
        self.exercise()

    def test_success_exit_is_not_early_rejection(self):
        self.exercise("wrong-exit")

    def test_missing_diagnostic_rejected(self):
        self.exercise("missing-diagnostic")

    def test_changed_conflict_file_rejected(self):
        self.exercise("changed-sentinel")

    def test_database_outside_case_directory_rejected(self):
        self.exercise("new-database")

    def test_surviving_process_rejected(self):
        self.exercise("orphan")

    def test_timeout_preserves_partial_output_and_stops_child(self):
        self.exercise("timeout")

    def test_acl_acquire_failure_prevents_desktop_launch(self):
        self.exercise("acl-acquire")

    def test_acl_restoration_failure_cannot_pass(self):
        result = self.exercise("acl-restore")
        self.assertIn("acl_restore", [f["phase"] for f in result["failures"]])

    def test_acl_case_requires_access_denied_diagnostic_and_restores_on_failure(self):
        self.exercise("acl-diagnostic")

    def test_acl_is_restored_after_desktop_timeout(self):
        self.exercise("acl-timeout")

    def test_summary_cannot_hide_missing_cases_or_watcher_failures(self):
        watcher = {
            "passed": True,
            "worker_exit_code": 0,
            "completed": ["default_directory_watchers", "startup_cases"],
            "default_change_notifications": 0,
            "default_watcher_error": None,
        }
        cases = {
            "passed": True,
            "phase": "complete",
            "failures": [],
            "cases": [
                {
                    "case": name,
                    "exit_code": 2,
                    "diagnostic_verified": True,
                    "owned_files_unchanged": True,
                    "remaining_processes": [],
                    "acl": {"denied": True, "original_sddl": "original"},
                    "acl_restoration": {
                        "restored": True,
                        "equivalent": True,
                        "original_sddl": "original",
                        "sddl": "original",
                    },
                }
                for name in startup.CASE_NAMES
            ],
        }
        startup.validate_results(watcher, cases)
        for target, field, value in [
            ("watcher", "completed", []),
            ("watcher", "default_change_notifications", 1),
            ("watcher", "default_watcher_error", "failed"),
            ("cases", "cases", cases["cases"][:-1]),
            ("cases", "failures", [{"phase": "cleanup"}]),
        ]:
            with self.subTest(field=field):
                w, c = deepcopy(watcher), deepcopy(cases)
                (w if target == "watcher" else c)[field] = value
                with self.assertRaises(AssertionError):
                    startup.validate_results(w, c)
        for restoration in [
            None,
            {"restored": False},
            {"restored": True, "equivalent": False, "original_sddl": "original"},
            {"restored": True, "equivalent": True, "original_sddl": "other"},
        ]:
            with self.subTest(restoration=restoration):
                c = deepcopy(cases)
                c["cases"][-1]["acl_restoration"] = restoration
                with self.assertRaises((AssertionError, TypeError)):
                    startup.validate_results(watcher, c)


class StartupSupervisor(unittest.TestCase):
    def exercise(self, fault):
        with tempfile.TemporaryDirectory(prefix="heed-supervisor-fault-") as temporary:
            base = Path(temporary)
            root = base / "owned"
            root.mkdir()
            package = base / "test.zip"
            package.write_bytes(b"synthetic")
            artifacts = base / "artifacts"
            process = Process()
            process.returncode = None if fault == "timeout-kill-failure" else 0

            def communicate(timeout):
                if fault == "timeout-kill-failure":
                    raise subprocess.TimeoutExpired(
                        "owned-node", 240, output=b"partial", stderr=b""
                    )
                return b"", b""

            process.communicate = communicate
            if fault == "timeout-kill-failure":
                process.wait = lambda timeout: (_ for _ in ()).throw(
                    subprocess.TimeoutExpired("owned-node", timeout)
                )
            with (
                patch.object(startup.tempfile, "mkdtemp", return_value=str(root)),
                patch.object(
                    startup.gui.package_check, "extract_portable", return_value={"files": {}}
                ) as extract,
                patch.object(startup.subprocess, "Popen", return_value=process) as spawn,
                patch.object(
                    startup.subprocess,
                    "run",
                    side_effect=subprocess.CalledProcessError(5, "taskkill"),
                ),
                patch.object(
                    startup,
                    "observe",
                    side_effect=RuntimeError("query unavailable") if fault == "query" else None,
                    return_value=[],
                ),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                code = startup.run(
                    package,
                    artifacts,
                    "0" * 64 if fault == "untrusted" else startup.gui.package_check.digest(package),
                )
            report = json.loads((artifacts / "report.json").read_text(encoding="utf-8"))
            self.assertEqual(code, 1)
            self.assertFalse(report["passed"])
            if fault == "untrusted":
                extract.assert_not_called()
                spawn.assert_not_called()
            elif fault in ("query", "timeout-kill-failure"):
                self.assertTrue(root.exists())
                self.assertEqual(report["retained_owned_root"], str(root))
            else:
                self.assertFalse(root.exists())
            return report

    def test_untrusted_package_rejected_before_extract_or_spawn(self):
        self.exercise("untrusted")

    def test_missing_watcher_report_fails_even_with_zero_exit(self):
        self.exercise("missing-report")

    def test_failed_query_retains_root(self):
        self.exercise("query")

    def test_supervisor_timeout_and_failed_termination_retain_root(self):
        report = self.exercise("timeout-kill-failure")
        self.assertTrue(report["failures"][0]["timed_out"])
        self.assertFalse(report["supervisor_exited"])


if __name__ == "__main__":
    unittest.main()
