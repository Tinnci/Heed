#!/usr/bin/env python3
"""Fault injection at the runner boundary; no desktop or real profile is opened."""

import contextlib
import io
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

gui = load_script("gui", Path(__file__).with_name("test-windows-profile-gui.py"))


class Process:
    pid = 999999
    returncode = 0

    def poll(self):
        return self.returncode

    def wait(self, timeout):
        return self.returncode


class RunnerFailures(unittest.TestCase):
    def exercise(self, scenario):
        with tempfile.TemporaryDirectory(prefix="heed-runner-fault-") as temporary:
            base = Path(temporary)
            root = base / "owned"
            root.mkdir()
            package = base / "synthetic.zip"
            package.write_bytes(b"synthetic-package")
            artifacts = base / "artifacts"
            process = Process()

            def communicate(*args, **kwargs):
                if scenario in ("double-timeout", "kill-nonzero", "wait-timeout"):
                    raise subprocess.TimeoutExpired(
                        "synthetic-node", 240, output=b"partial stdout", stderr=b"partial stderr"
                    )
                if scenario != "missing-report":
                    gui_result = {
                        "passed": True,
                        "actual_relaunch_validated": scenario != "false-relaunch",
                        "runner_launches": 2 if scenario == "runner-reopen" else 1,
                        "completed": []
                        if scenario == "missing-shell"
                        else ["shell_theme_and_focus"],
                        "theme_after_reopen": "light" if scenario == "lost-theme" else "dark",
                    }
                    if scenario.startswith("close-"):
                        gui_result.update(
                            normal_close_validated=scenario != "close-false",
                            normal_closes=[
                                {
                                    "exited": scenario != "close-alive",
                                    "request": {
                                        "requested": True,
                                        "forced": scenario == "close-forced",
                                    },
                                }
                                for _ in range(1 if scenario == "close-once" else 2)
                            ],
                        )
                        if scenario == "close-interrupted":
                            gui_result["interruptions"] = [{"desktop_pid": 123}]
                    (artifacts / "gui-report.json").write_text(
                        "bad JSON" if scenario == "bad-report" else json.dumps(gui_result)
                    )
                return b"node output", b"node stderr"

            process.communicate = communicate
            if scenario in ("double-timeout", "kill-nonzero", "wait-timeout"):
                process.returncode = None
                process.wait = lambda timeout: (_ for _ in ()).throw(
                    subprocess.TimeoutExpired("owned-node-wait", timeout)
                )
            if scenario == "nonzero":
                process.returncode = 17

            def kill(*args, **kwargs):
                if scenario == "double-timeout":
                    raise subprocess.TimeoutExpired("synthetic-taskkill", 30)
                if scenario == "kill-nonzero":
                    raise subprocess.CalledProcessError(5, "synthetic-taskkill")
                return subprocess.CompletedProcess(args, 0)

            def cleanup(root):
                if scenario == "query-failure":
                    raise RuntimeError("native query unavailable")
                return True

            with contextlib.ExitStack() as stack:
                stack.enter_context(patch.object(gui.tempfile, "mkdtemp", return_value=str(root)))
                stack.enter_context(
                    patch.object(
                        gui.package_check,
                        "extract_portable",
                        side_effect=ValueError("bad package layout")
                        if scenario == "extract"
                        else None,
                        return_value={"files": {}},
                    )
                )
                stack.enter_context(
                    patch.object(
                        gui.subprocess,
                        "Popen",
                        side_effect=OSError("spawn failed") if scenario == "spawn" else None,
                        return_value=process,
                    )
                )
                stack.enter_context(patch.object(gui.subprocess, "run", side_effect=kill))
                stack.enter_context(patch.object(gui, "cleanup_processes", side_effect=cleanup))
                stack.enter_context(
                    patch.object(
                        gui,
                        "validate_state",
                        side_effect=ValueError("bad state") if scenario == "state" else None,
                        return_value={},
                    )
                )
                stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
                code = gui.run(
                    package,
                    artifacts,
                    "0" * 64 if scenario == "untrusted" else gui.package_check.digest(package),
                    "core-relaunch"
                    if scenario in ("false-relaunch", "runner-reopen")
                    else "normal-close"
                    if scenario.startswith("close-")
                    else "interruption",
                )
            report = json.loads((artifacts / "report.json").read_text())
            self.assertEqual(code, 1)
            self.assertFalse(report["passed"])
            self.assertTrue(report["failures"])
            if scenario in ("double-timeout", "kill-nonzero", "wait-timeout"):
                self.assertEqual((artifacts / "node.stdout.log").read_bytes(), b"partial stdout")
                self.assertEqual((artifacts / "node.stderr.log").read_bytes(), b"partial stderr")
                self.assertTrue(root.exists())
                self.assertEqual(report["retained_owned_root"], str(root))
                self.assertTrue(report["failures"][0]["timed_out"])
            if scenario == "query-failure":
                self.assertTrue(root.exists())
                self.assertFalse(report["no_owned_processes"])
            return report

    def test_double_timeout_keeps_primary_partial_output_cleanup_error_and_final_report(self):
        report = self.exercise("double-timeout")
        self.assertEqual(
            [e["phase"] for e in report["failures"][:3]], ["gui", "node_tree_cleanup", "node_wait"]
        )

    def test_nonzero_taskkill_is_reported_and_root_retained(self):
        report = self.exercise("kill-nonzero")
        self.assertEqual(report["failures"][1]["returncode"], 5)

    def test_wait_timeout_is_reported_even_after_successful_taskkill(self):
        self.exercise("wait-timeout")

    def test_missing_node_report(self):
        self.exercise("missing-report")

    def test_malformed_node_report(self):
        self.exercise("bad-report")

    def test_nonzero_node_keeps_exit_code(self):
        report = self.exercise("nonzero")
        self.assertEqual(report["gui_exit_code"], 17)

    def test_cleanup_query_failure_retains_owned_root(self):
        self.exercise("query-failure")

    def test_spawn_failure_is_reported(self):
        self.exercise("spawn")

    def test_extract_failure_is_reported(self):
        self.exercise("extract")

    def test_state_failure_is_reported(self):
        self.exercise("state")

    def test_untrusted_package_is_rejected_before_extract_or_gui(self):
        report = self.exercise("untrusted")
        self.assertEqual(report["phase"], "package_trust")
        self.assertNotIn("command", report)

    def test_missing_application_relaunch_cannot_pass(self):
        self.assertEqual(self.exercise("false-relaunch")["phase"], "gui_report")

    def test_runner_spawned_replacement_cannot_pass_as_application_relaunch(self):
        self.assertEqual(self.exercise("runner-reopen")["phase"], "gui_report")

    def test_old_shell_report_or_lost_theme_cannot_pass_current_ui_acceptance(self):
        for scenario in ["missing-shell", "lost-theme"]:
            with self.subTest(scenario=scenario):
                self.assertEqual(self.exercise(scenario)["phase"], "gui_report")

    def test_normal_close_rejects_false_incomplete_forced_and_surviving_process_reports(self):
        for scenario in [
            "close-false",
            "close-alive",
            "close-forced",
            "close-once",
            "close-interrupted",
        ]:
            with self.subTest(scenario=scenario):
                self.assertEqual(self.exercise(scenario)["phase"], "gui_report")

    def test_unwritable_report_is_diagnosed_on_stderr(self):
        with (
            tempfile.TemporaryDirectory() as temporary,
            contextlib.redirect_stderr(io.StringIO()) as stderr,
        ):
            report = {"passed": True}
            self.assertFalse(gui.save_report(Path(temporary) / "missing", report))
            self.assertFalse(report["passed"])
            self.assertIn("Final report could not be written", stderr.getvalue())

    def test_fallback_cleanup_never_targets_unrelated_process_or_reused_pid(self):
        root = Path("C:/synthetic-owned")
        unrelated = {
            "ProcessId": 12,
            "Name": "msedgewebview2.exe",
            "Arguments": ["--other=C:\\synthetic-owned\\"],
        }
        own = {
            "ProcessId": 13,
            "Name": "heed-core.exe",
            "ExecutablePath": "C:\\synthetic-owned\\heed-core.exe",
            "Created": "first",
        }
        snapshots = [[unrelated, own], [unrelated, {**own, "Created": "replacement"}], [unrelated]]

        def query(command, **kwargs):
            self.assertEqual(command[0], "powershell.exe")  # taskkill would fail the test.
            return subprocess.CompletedProcess(
                command, 0, stdout=json.dumps({"processes": snapshots.pop(0)}).encode()
            )

        with patch.object(gui.subprocess, "run", side_effect=query):
            self.assertTrue(gui.cleanup_processes(root))


if __name__ == "__main__":
    unittest.main()
