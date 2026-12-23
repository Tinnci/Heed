#!/usr/bin/env python3
"""No vault/network access: first-run harness trust, cleanup and report regressions."""

import contextlib
import io
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script
from windows_setup_mailbox import validate_request

setup = load_script("setup_gui", Path(__file__).with_name("test-windows-setup-gui.py"))


class RunnerTests(unittest.TestCase):
    def exercise(self, fault, scenario="initial-setup"):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            package, helper = base / "package.zip", base / "helper.exe"
            package.write_bytes(b"package")
            helper.write_bytes(b"helper")
            artifacts = base / "artifacts"
            actions = []

            class Mailbox:
                name = "heed-gui-" + "a" * 32

            class Context:
                def __enter__(self):
                    return Mailbox()

                def __exit__(self, *args):
                    actions.append("mailbox_removed")

            class Process:
                pid = 999999
                returncode = 1 if fault == "node-exit" else 0

                def communicate(self, *args, **kwargs):
                    if fault == "node-timeout":
                        raise subprocess.TimeoutExpired(
                            "node", 300, output=b"partial", stderr=b"partial-error"
                        )
                    (artifacts / "gui-report.json").write_text(json.dumps({"passed": True}))
                    return b"node", b""

                def poll(self):
                    return self.returncode

                def wait(self, timeout):
                    return self.returncode

            def run(command, **kwargs):
                action = command[-2].split("::")[-1]
                actions.append(action)
                code = (
                    7
                    if (fault == "claim" and action == "gui_prepare")
                    or (fault == "cleanup" and action == "cleanup")
                    else 0
                )
                output = (
                    b"0 passed; 0 failed"
                    if fault == "empty-helper" and action == "gui_prepare"
                    else b"1 passed; 0 failed"
                )
                return subprocess.CompletedProcess(command, code, output, b"")

            with contextlib.ExitStack() as stack:
                for owner, name, kwargs in [
                    (setup, "require_greenmail", {"return_value": None}),
                    (setup, "local_mailbox", {"return_value": Context()}),
                    (setup, "recovery_fixture", {"return_value": {}}),
                    (setup.tempfile, "gettempdir", {"return_value": temporary}),
                    (setup.gui.package_check, "extract_portable", {"return_value": {"files": {}}}),
                    (setup.subprocess, "run", {"side_effect": run}),
                    (setup.subprocess, "Popen", {"return_value": Process()}),
                    (
                        setup.gui,
                        "cleanup_processes",
                        {
                            "side_effect": RuntimeError("query lost")
                            if fault == "process-cleanup"
                            else None,
                            "return_value": True,
                        },
                    ),
                    (setup, "validate_gui", {"return_value": None}),
                    (
                        setup,
                        "validate_online_state",
                        {
                            "side_effect": ValueError("wrong database")
                            if fault == "state"
                            else None,
                            "return_value": {},
                        },
                    ),
                    (
                        setup,
                        "validate_recovery_state",
                        {
                            "side_effect": ValueError("wrong recovery database")
                            if fault == "state"
                            else None,
                            "return_value": {},
                        },
                    ),
                ]:
                    stack.enter_context(patch.object(owner, name, **kwargs))
                stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
                code = setup.run(
                    package,
                    helper,
                    artifacts,
                    setup.gui.package_check.digest(package),
                    "0" * 64
                    if fault == "untrusted-helper"
                    else setup.gui.package_check.digest(helper),
                    3143,
                    scenario=scenario,
                )
            report = json.loads((artifacts / "report.json").read_text())
            self.assertEqual(code, 1)
            self.assertFalse(report["passed"])
            self.assertTrue(report["failures"])
            if fault == "untrusted-helper":
                self.assertEqual(actions, [])
                self.assertNotIn("owned_root", report)
            elif fault == "process-cleanup":
                self.assertNotIn("cleanup", actions)
                self.assertTrue(Path(report["retained_owned_root"]).exists())
            else:
                self.assertIn("cleanup", actions)
                self.assertIn("mailbox_removed", actions)
                if fault == "cleanup":
                    self.assertTrue(Path(report["retained_owned_root"]).exists())
                else:
                    self.assertTrue(report["credential_cleanup_verified"])
                    self.assertTrue(report["temporary_removed"])
            if fault == "node-timeout":
                self.assertEqual((artifacts / "node.stdout.log").read_bytes(), b"partial")
                self.assertTrue(report["failures"][0]["timed_out"])

    def test_helper_trust_precedes_any_credential_or_mailbox_action(self):
        self.exercise("untrusted-helper")

    def test_prepare_failure_still_invokes_independent_cleanup(self):
        self.exercise("claim")

    def test_zero_executed_helper_tests_cannot_pass(self):
        self.exercise("empty-helper")

    def test_nonzero_gui_preserves_failure_and_cleans_claim(self):
        self.exercise("node-exit")

    def test_timeout_preserves_partial_output_and_cleans_claim(self):
        self.exercise("node-timeout")

    def test_state_failure_cleans_owned_credential(self):
        self.exercise("state")

    def test_credential_cleanup_failure_retains_ownership_marker_directory(self):
        self.exercise("cleanup")

    def test_unknown_process_exit_keeps_claim_for_recovery(self):
        self.exercise("process-cleanup")

    def test_password_recovery_failures_use_the_same_cleanup_guards(self):
        for fault in [
            "untrusted-helper",
            "claim",
            "node-exit",
            "node-timeout",
            "state",
            "cleanup",
            "process-cleanup",
        ]:
            for scenario in ["password-recovery", "password-correction"]:
                with self.subTest(fault=fault, scenario=scenario):
                    self.exercise(fault, scenario)

    def test_mailbox_helper_rejects_real_names_remote_hosts_and_unknown_actions(self):
        valid = {"port": 3143, "mailbox": "heed-gui-" + "a" * 32, "action": "seen"}
        validate_request(valid)
        for invalid in [
            {**valid, "mailbox": "INBOX"},
            {**valid, "host": "remote.example"},
            {**valid, "port": True},
            {**valid, "action": "delete"},
            {**valid, "mailbox": "heed-gui-../other"},
        ]:
            with self.assertRaises(ValueError):
                validate_request(invalid)

    def test_setup_report_requires_offline_to_online_identity_and_real_relaunch(self):
        valid = {
            "passed": True,
            "scenario": "initial-setup",
            "initial_setup_validated": True,
            "actual_relaunch_validated": True,
            "relaunch_request": {"runner_launches": 1},
            "runner_launches": 2,
            "process_observations": [{"expected_online": v} for v in [False, True, True]],
            "remote_seen_confirmed": True,
            "reading_kept_remote_unread": True,
            "new_arrival": True,
            "normal_close_validated": True,
            "normal_closes": [{"exited": True, "request": {"requested": True, "forced": False}}]
            * 2,
        }
        setup.validate_gui(valid)
        for key, value in [
            ("actual_relaunch_validated", False),
            ("remote_seen_confirmed", False),
            ("runner_launches", 3),
            ("process_observations", [{"expected_online": True}] * 3),
            ("interruptions", [{}]),
            ("normal_closes", valid["normal_closes"][:1]),
        ]:
            with self.assertRaises(AssertionError):
                setup.validate_gui({**valid, key: value})

    def test_password_report_requires_original_offline_intent_and_dialog_checks(self):
        valid = {
            "passed": True,
            "scenario": "password-recovery",
            "password_recovery_validated": True,
            "actual_relaunch_validated": True,
            "offline_pending_validated": True,
            "password_cancel_cleared": True,
            "empty_password_rejected": True,
            "config_unchanged": True,
            "relaunch_request": {"runner_launches": 1},
            "runner_launches": 2,
            "process_observations": [{"expected_online": v} for v in [False, True, True]],
            "remote_seen_confirmed": True,
            "new_arrival": True,
            "normal_close_validated": True,
            "normal_closes": [{"exited": True, "request": {"requested": True, "forced": False}}]
            * 2,
        }
        setup.validate_gui(valid, "password-recovery")
        for key in [
            "password_recovery_validated",
            "offline_pending_validated",
            "password_cancel_cleared",
            "empty_password_rejected",
            "config_unchanged",
            "remote_seen_confirmed",
        ]:
            with self.subTest(key=key), self.assertRaises(AssertionError):
                setup.validate_gui({**valid, key: False}, "password-recovery")
        with self.assertRaises(AssertionError):
            setup.validate_gui(valid, "initial-setup")

    def test_correction_requires_two_contiguous_native_relaunches_and_rejection(self):
        identities = [{"host": {"ProcessId": i, "Created": str(i)}} for i in [11, 12, 13]]
        valid = {
            "passed": True,
            "scenario": "password-correction",
            "password_recovery_validated": True,
            "actual_relaunch_validated": True,
            "offline_pending_validated": True,
            "password_cancel_cleared": True,
            "empty_password_rejected": True,
            "config_unchanged": True,
            "relaunch_request": {"runner_launches": 1},
            "runner_launches": 2,
            "process_observations": [{"expected_online": v} for v in [False, True, True, True]],
            "remote_seen_confirmed": True,
            "new_arrival": True,
            "normal_close_validated": True,
            "normal_closes": [{"exited": True, "request": {"requested": True, "forced": False}}]
            * 2,
            "login_rejection": {
                "error_code": "imap_login_rejected",
                "core_available": True,
                "cached_search_and_read": True,
                "remote_unread": True,
            },
            "relaunches": [
                {"previous": identities[i], "replacement": identities[i + 1], "runner_launches": 1}
                for i in range(2)
            ],
            "completed": ["login_rejected"],
            "rejected_backup": "owned backup",
        }
        setup.validate_gui(valid, "password-correction")
        for key, value in [
            ("relaunches", valid["relaunches"][:1]),
            ("process_observations", valid["process_observations"][:3]),
            ("completed", []),
            ("rejected_backup", ""),
        ]:
            with self.subTest(key=key), self.assertRaises(AssertionError):
                setup.validate_gui({**valid, key: value}, "password-correction")
        for key, value in [
            ("error_code", "imap_sync_failed"),
            ("core_available", False),
            ("cached_search_and_read", False),
            ("remote_unread", False),
        ]:
            with self.subTest(key=key), self.assertRaises(AssertionError):
                setup.validate_gui(
                    {**valid, "login_rejection": {**valid["login_rejection"], key: value}},
                    "password-correction",
                )
        for key, value in [
            ("previous", identities[0]),
            ("replacement", identities[0]),
            ("runner_launches", 2),
        ]:
            with self.subTest(key=key), self.assertRaises(AssertionError):
                setup.validate_gui(
                    {
                        **valid,
                        "relaunches": [
                            valid["relaunches"][0],
                            {**valid["relaunches"][1], key: value},
                        ],
                    },
                    "password-correction",
                )


if __name__ == "__main__":
    unittest.main()
