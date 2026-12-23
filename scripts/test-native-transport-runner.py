#!/usr/bin/env python3
"""Controlled infrastructure failures for the native transport runner (no Rust build)."""

import argparse
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

runner = load_script("transport_runner", Path(__file__).with_name("test-native-transport.py"))
ARTIFACTS = None
FIXTURES = None


def fixture_hashes(root):
    return {
        p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in root.iterdir() if p.is_file()
    }


def metadata(report, artifacts, source_record):
    report["source_before"] = runner.source_hashes()
    report["controlled_runner_injection"] = True


FIRST = {
    "case": "Plain/None",
    "category": "success",
    "expected_category": "success",
    "elapsed_ms": 1,
    "passed": True,
}
PARTIAL = "print(" + repr("transport_result=" + json.dumps(FIRST)) + ",flush=True);"


class FailureReports(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.storage = tempfile.TemporaryDirectory(prefix="heed-runner-guards-")
        cls.template = Path(cls.storage.name) / "template"
        if FIXTURES:
            shutil.copytree(FIXTURES, cls.template)
        else:
            runner.prepare(cls.template, "openssl")

    @classmethod
    def tearDownClass(cls):
        cls.storage.cleanup()

    def setUp(self):
        self.storage = tempfile.TemporaryDirectory(prefix="heed-runner-case-")
        self.addCleanup(self.storage.cleanup)
        self.root = Path(self.storage.name)
        self.fixtures = self.root / "caller-fixtures"
        shutil.copytree(self.template, self.fixtures)
        self.before = fixture_hashes(self.fixtures)
        self.output = self.root / "report"
        self.output.mkdir()

    def execute(
        self, code="raise SystemExit(7)", *, certificates=True, timeout=1, build=None, prepare=None
    ):
        command = [sys.executable, "-u", "-c", code]

        def copy_fixtures(destination, openssl):
            shutil.copytree(self.fixtures, destination)

        with (
            patch.object(runner, "metadata", metadata),
            patch.object(runner, "prepare", prepare or copy_fixtures),
            patch.object(runner, "build_binary", build or (lambda *_: Path(sys.executable))),
            patch.object(runner, "test_command", lambda _: command),
            patch.object(runner, "TEST_TIMEOUT", timeout),
            redirect_stdout(io.StringIO()),
        ):
            status = runner.execute(self.output, self.fixtures if certificates else None)
        report = json.loads((self.output / "report.json").read_text())
        self.assertEqual(status, 1)
        self.assertFalse(report["passed"])
        self.assertTrue(report["cleanup"]["peers_stopped"])
        self.assertTrue(report["cleanup"]["children_reaped"])
        self.assertEqual(report["cleanup"]["errors"], [])
        self.assertEqual(fixture_hashes(self.fixtures), self.before)
        if ARTIFACTS:
            shutil.copytree(self.output, ARTIFACTS / self._testMethodName)
        return report

    def fixture_subprocess_failure(self, *, timed_out):
        code = "import sys,time;print('fixture stdout',flush=True);print('fixture stderr',file=sys.stderr,flush=True);"
        code += "time.sleep(30)" if timed_out else "sys.exit(17)"
        command = [sys.executable, "-u", "-c", code]
        real_prepare, real_run = runner.prepare, subprocess.run

        def prepare(destination, openssl):
            def run(args, **kwargs):
                # Exercise the actual fixture generator; replace only its first
                # OpenSSL command with a real failing/blocked Python process.
                self.assertEqual(args[:3], [openssl, "req", "-x509"])
                self.assertEqual(kwargs["timeout"], 30)
                return real_run(command, **{**kwargs, "timeout": 2})

            with patch.object(subprocess, "run", run):
                real_prepare(destination, openssl)

        report = self.execute(certificates=False, prepare=prepare)
        self.assertEqual(report["failure_stage"], "fixture_prepare")
        self.assertEqual(
            report["failure_type"], "TimeoutExpired" if timed_out else "CalledProcessError"
        )
        self.assertEqual(report["completed_cases"], [])
        self.assertEqual(report["unfinished_cases"], runner.CASE_IDS)
        self.assertEqual(report["passed_cases"], 0)
        self.assertEqual(report["peer_observations"], [])
        self.assertEqual(report["processes"], {})
        self.assertTrue(report["source_unchanged"])
        self.assertTrue(report["cleanup"]["owned_fixtures_removed"])
        self.assertFalse(report["cleanup"]["caller_fixtures_preserved"])
        self.assertIn("fixture stdout", (self.output / "failure-stdout.log").read_text())
        self.assertIn("fixture stderr", (self.output / "failure-stderr.log").read_text())
        self.assertEqual(
            report["failed_subprocess"],
            {
                "command": command,
                "returncode": None if timed_out else 17,
                "timed_out": timed_out,
                "timeout_seconds": 2 if timed_out else None,
            },
        )

    def test_fixture_generation_nonzero_records_subprocess(self):
        self.fixture_subprocess_failure(timed_out=False)

    def test_fixture_generation_timeout_records_subprocess(self):
        self.fixture_subprocess_failure(timed_out=True)

    def test_empty_fixture_leaves_report_and_preserves_input(self):
        for p in self.fixtures.iterdir():
            p.unlink()
        self.before = {}
        report = self.execute()
        self.assertEqual(report["failure_stage"], "fixture_validate")
        self.assertEqual(report["completed_cases"], [])
        self.assertEqual(report["unfinished_cases"], runner.CASE_IDS)
        self.assertNotIn("test", report["processes"])
        self.assertTrue(self.fixtures.is_dir())

    def test_wrong_leaf_cannot_count_as_hostname_rejection(self):
        for suffix in ("pem", "key"):
            shutil.copyfile(
                self.fixtures / ("mismatch." + suffix), self.fixtures / ("valid." + suffix)
            )
        self.before = fixture_hashes(self.fixtures)
        report = self.execute()
        self.assertEqual(report["failure_stage"], "fixture_validate")
        self.assertEqual(report["passed_cases"], 0)
        self.assertNotIn("test", report["processes"])

    def test_nonzero_preserves_completed_cases_and_stderr(self):
        report = self.execute(
            PARTIAL + "import sys; print('injected child failure',file=sys.stderr);sys.exit(7)"
        )
        self.assertEqual(report["failure_stage"], "test_exit")
        self.assertEqual(report["processes"]["test"]["returncode"], 7)
        self.assertEqual(report["completed_cases"], ["Plain/None"])
        self.assertEqual(len(report["unfinished_cases"]), 15)
        self.assertIn("injected child failure", (self.output / "test-stderr.log").read_text())

    def test_timeout_reaps_child_and_releases_held_peer(self):
        code = (
            PARTIAL
            + "import os,json,socket,time; c=json.loads(os.environ['HEED_TRANSPORT_TEST_CASES'])[3];"
            "s=socket.create_connection(('127.0.0.1',c['port']));time.sleep(30)"
        )
        report = self.execute(code, timeout=0.5)
        self.assertEqual(report["failure_stage"], "test_timeout")
        self.assertTrue(report["processes"]["test"]["timed_out"])
        self.assertEqual(report["completed_cases"], ["Plain/None"])
        self.assertTrue(report["peer_observations"][3]["held"])
        self.assertFalse(report["peer_observations"][3]["hold_expired"])

    def test_build_nonzero_captures_output_before_any_peer(self):
        def build(report, artifacts):
            result = runner.record_process(
                report,
                artifacts,
                "build",
                [
                    sys.executable,
                    "-c",
                    "import sys;print('injected build failure',file=sys.stderr);sys.exit(9)",
                ],
                5,
            )
            self.assertEqual(result["returncode"], 9)
            raise RuntimeError("injected build failure")

        report = self.execute(build=build)
        self.assertEqual(report["failure_stage"], "build")
        self.assertEqual(report["peer_observations"], [])
        self.assertEqual(report["passed_cases"], 0)
        self.assertIn("injected build failure", (self.output / "build-stderr.log").read_text())

    def test_peer_contract_cannot_be_replaced_by_claimed_client_success(self):
        rows = []
        for case in runner.CASE_IDS:
            category = runner.CATEGORIES.get(case.split("/")[1], "timeout")
            rows.append(
                {
                    "case": case,
                    "category": category,
                    "expected_category": category,
                    "passed": True,
                    "elapsed_ms": 700,
                }
            )
        code = "\n".join(
            "print(" + repr("transport_result=" + json.dumps(row)) + ")" for row in rows
        )
        report = self.execute(code)
        self.assertEqual(report["failure_stage"], "peer_contract")
        self.assertEqual(len(report["completed_cases"]), 16)
        self.assertEqual(report["passed_cases"], 0)
        self.assertTrue(all(p["connections"] == 0 for p in report["peer_observations"]))

    def test_owned_fixtures_cleaned_on_failure(self):
        report = self.execute(certificates=False)
        self.assertEqual(report["failure_stage"], "test_exit")
        self.assertTrue(report["cleanup"]["owned_fixtures_removed"])
        self.assertFalse(report["cleanup"]["caller_fixtures_preserved"])

    def test_malformed_result_retains_prior_case(self):
        report = self.execute(PARTIAL + "print('transport_result={bad json')")
        self.assertEqual(report["failure_stage"], "test_output")
        self.assertEqual(report["completed_cases"], ["Plain/None"])

    def test_inherited_test_secrets_are_not_passed_to_child(self):
        code = "import os;assert 'HEED_FOREIGN' not in os.environ;assert 'SSLKEYLOGFILE' not in os.environ;raise SystemExit(7)"
        with patch.dict(
            os.environ, {"HEED_FOREIGN": "not-a-real-secret", "SSLKEYLOGFILE": "never-create-this"}
        ):
            report = self.execute(code)
        self.assertEqual(report["processes"]["test"]["returncode"], 7)
        self.assertEqual((self.output / "test-stderr.log").read_text(), "")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--certificates",
        type=Path,
        help="optional caller-owned valid fixtures when OpenSSL CLI is absent",
    )
    parser.add_argument(
        "--artifacts", type=Path, help="new directory to retain reports of deliberately failed runs"
    )
    args = parser.parse_args()
    FIXTURES = args.certificates.resolve() if args.certificates else None
    ARTIFACTS = args.artifacts.resolve() if args.artifacts else None
    if ARTIFACTS:
        ARTIFACTS.mkdir(parents=True, exist_ok=False)
    unittest.main(argv=[sys.argv[0]], verbosity=2)
