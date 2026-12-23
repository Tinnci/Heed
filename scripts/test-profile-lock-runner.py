#!/usr/bin/env python3
"""Negative checks for the lock probe; no real profile, account or native ACL."""

import io
import json
import os
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

probe = load_script("probe", Path(__file__).with_name("test-profile-lock.py"))


class Contract(unittest.TestCase):
    def test_success_or_other_failure_cannot_substitute_for_lock_rejection(self):
        diagnostic = b"profile database is already in use"
        probe.validate_rejection(1, b"", diagnostic)
        for code, stdout, stderr in [
            (0, b"", diagnostic),
            (2, b"", diagnostic),
            (1, b"response frame", diagnostic),
            (1, b"", b"access denied"),
        ]:
            with (
                self.subTest(code=code, stdout=stdout, stderr=stderr),
                self.assertRaises(AssertionError),
            ):
                probe.validate_rejection(code, stdout, stderr)

    def test_recovery_cannot_replace_identity_or_lose_cache_event_or_search(self):
        before = {
            "message": {"id": "entry", "body": "cache"},
            "operation": {"id": "operation", "command_id": "original", "status": "pending"},
            "events": [{"sequence": 1, "kind": "opened"}],
            "search": ["entry"],
        }
        for field, value in [
            ("message", {"id": "entry", "body": None}),
            ("operation", {"id": "replacement", "command_id": "original", "status": "pending"}),
            (
                "operation",
                {"id": "operation", "command_id": "original", "status": "remote_confirmed"},
            ),
            ("events", []),
            ("search", []),
        ]:
            after = deepcopy(before)
            after[field] = value
            with self.subTest(field=field), self.assertRaises(AssertionError):
                probe.validate_state(before, after)

    def test_timeout_keeps_partial_streams(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with patch.object(
                probe.subprocess,
                "run",
                side_effect=subprocess.TimeoutExpired(
                    "core", 15, output=b"partial stdout", stderr=b"partial stderr"
                ),
            ):
                with self.assertRaises(subprocess.TimeoutExpired):
                    probe.execute(["core"], root, "timed-out")
            self.assertEqual((root / "timed-out.stdout.log").read_bytes(), b"partial stdout")
            self.assertEqual((root / "timed-out.stderr.log").read_bytes(), b"partial stderr")

    def test_constructor_is_tracked_even_when_handshake_fails(self):
        sessions = []
        with patch.object(probe.cli.Core, "__init__", side_effect=RuntimeError("hello failed")):
            with self.assertRaises(RuntimeError):
                probe.OwnedCore(None, None, sessions)
        self.assertEqual(len(sessions), 1)


class Supervisor(unittest.TestCase):
    def exercise(self, fault):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            binary = base / "fake-core"
            binary.write_bytes(b"fake executable; never launched")
            root = base / "owned"
            root.mkdir()
            artifacts = base / "artifacts"

            def scenario(binary, owned, out, report, sessions, failure):
                self.assertNotIn("HEED_IMAP_PASSWORD", os.environ)
                self.assertNotIn("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", os.environ)
                if fault == "worker":
                    raise RuntimeError("synthetic worker failure")
                if fault == "exit-unknown":

                    class Process:
                        pid = 999999
                        returncode = None

                        def poll(self):
                            return None

                    class Session:
                        process = Process()

                    sessions.append(Session())

            with (
                patch.dict(
                    os.environ,
                    {
                        "HEED_IMAP_PASSWORD": "synthetic",
                        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS": "synthetic",
                    },
                ),
                patch.object(
                    probe, "WINDOWS", fault in ("untrusted", "query-failure", "remaining")
                ),
                patch.object(probe.tempfile, "mkdtemp", return_value=str(root)),
                patch.object(
                    probe,
                    "source_hashes",
                    side_effect=[
                        {"source": "before"},
                        {"source": "after" if fault == "inputs" else "before"},
                    ],
                ),
                patch.object(probe, "exercise", side_effect=scenario) as work,
                patch.object(
                    probe,
                    "stop",
                    side_effect=RuntimeError("exit unknown") if fault == "exit-unknown" else None,
                ),
                patch.object(
                    probe,
                    "execute",
                    side_effect=RuntimeError("native query failed")
                    if fault == "query-failure"
                    else None,
                    return_value=subprocess.CompletedProcess(
                        [], 0, b'{"processes":[{"ProcessId":999999}]}', b""
                    ),
                ),
                redirect_stdout(io.StringIO()),
            ):
                code = probe.run(
                    artifacts,
                    binary=binary,
                    package=binary if fault == "untrusted" else None,
                    expected_sha256="0" * 64,
                )
                self.assertEqual(os.environ["HEED_IMAP_PASSWORD"], "synthetic")
                if fault == "untrusted":
                    work.assert_not_called()
            result = json.loads((artifacts / "report.json").read_text())
            self.assertEqual(code, 1)
            self.assertFalse(result["passed"])
            self.assertTrue(result["failures"])
            if fault in ("exit-unknown", "query-failure", "remaining"):
                self.assertTrue(root.exists())
                self.assertFalse(result["owned_root_removed"])
            return result

    def test_untrusted_package_does_not_create_or_start_profile(self):
        report = self.exercise("untrusted")
        self.assertNotIn("owned_root", report)
        self.assertIn("untrusted package", report["failures"][0])

    def test_worker_failure_is_not_success_and_environment_is_restored(self):
        self.assertTrue(self.exercise("worker")["owned_root_removed"])

    def test_unknown_exit_preserves_owned_root(self):
        self.assertFalse(self.exercise("exit-unknown")["all_owned_handles_exited"])

    def test_native_query_failure_preserves_owned_root(self):
        self.exercise("query-failure")

    def test_remaining_native_process_preserves_owned_root(self):
        self.exercise("remaining")

    def test_changed_inputs_cannot_pass(self):
        self.exercise("inputs")

    def test_existing_evidence_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary)
            (path / "report.json").write_bytes(b"original")
            with self.assertRaises(FileExistsError):
                probe.run(path)
            self.assertEqual((path / "report.json").read_bytes(), b"original")


if __name__ == "__main__":
    unittest.main()
