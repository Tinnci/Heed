#!/usr/bin/env python3
"""No system input: helper supervision, default refusal, and retired CLI gate."""

import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock

from windows_key_process import run_key

SCRIPTS = Path(__file__).resolve().parent


class ProcessChecks(unittest.TestCase):
    def test_timeout_does_not_retry_or_release(self):
        execute = Mock(side_effect=subprocess.TimeoutExpired(["helper"], 10))
        result = run_key(["helper"], run=execute)
        self.assertEqual(result, {"passed": False, "state_known": False, "stage": "helper-timeout"})
        self.assertEqual(execute.call_count, 1)
        self.assertEqual(execute.call_args.kwargs["timeout"], 10)

    def test_launch_exception_stops(self):
        execute = Mock(side_effect=OSError("unavailable"))
        self.assertFalse(run_key(["helper"], run=execute)["passed"])
        execute.assert_called_once()

    def result(self, body, code=0):
        return run_key(
            ["helper"],
            run=Mock(
                return_value=subprocess.CompletedProcess(
                    ["helper"], code, json.dumps(body), "diagnostic"
                )
            ),
        )

    def test_strict_success_booleans_and_stage(self):
        valid = {"Passed": True, "StateKnown": True, "Stage": "complete"}
        self.assertTrue(self.result(valid)["passed"])
        for name in ["Passed", "StateKnown"]:
            for value in [False, "false", "true", 1, None]:
                with self.subTest(name=name, value=value):
                    self.assertFalse(self.result({**valid, name: value})["passed"])
        self.assertFalse(self.result({**valid, "Stage": "release"})["passed"])
        self.assertFalse(self.result(valid, code=1)["passed"])

    def test_malformed_result_fails_closed(self):
        for body in [None, [], {}, "bad", 10]:
            self.assertFalse(self.result(body)["passed"])
        execute = Mock(
            return_value=subprocess.CompletedProcess(["helper"], 0, "not-json", "failure")
        )
        result = run_key(["helper"], run=execute)
        self.assertFalse(result["passed"])
        self.assertEqual(result["stdout"], "not-json")
        self.assertEqual(result["stderr"], "failure")

    def test_partial_and_unknown_release_stay_failed(self):
        for stage in ["after-send", "before-release", "release", "after-release"]:
            for known in [False, True]:
                self.assertFalse(
                    self.result({"Passed": False, "StateKnown": known, "Stage": stage}, code=1)[
                        "passed"
                    ]
                )

    @unittest.skipUnless(os.name == "nt", "native PowerShell default gate")
    def test_default_refuses_before_target_observation(self):
        # No isolation override. The default guard must reject this unusable
        # target before loading the boundary or attempting process observation.
        result = subprocess.run(
            [
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                str(SCRIPTS / "windows-gui-key.ps1"),
                "-DesktopPid",
                "1",
                "-ExpectedPath",
                r"C:\unused\heed-desktop.exe",
                "-ExpectedCreated",
                "2026-09-30T00:00:00Z",
                "-Root",
                r"C:\unused",
                "-Key",
                "Tab",
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=10,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Exclusive disposable session required", result.stderr)
        self.assertNotIn("Add-Type", result.stderr)

    def test_uncertified_scenario_is_not_available(self):
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPTS / "test-windows-profile-gui.py"),
                "unused.zip",
                "--artifacts",
                "unused-output",
                "--expected-sha256",
                "unused",
                "--scenario",
                "native-keyboard",
            ],
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("invalid choice: 'native-keyboard'", result.stderr)


if __name__ == "__main__":
    unittest.main()
