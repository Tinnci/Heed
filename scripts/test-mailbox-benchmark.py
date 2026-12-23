#!/usr/bin/env python3
"""Regression checks for benchmark evidence/cleanup; uses the existing test Dovecot."""

import argparse
import json
import os
import sqlite3
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
suite = load_script("benchmark", ROOT / "scripts/benchmark-mailbox.py")


class EvidenceTests(unittest.TestCase):
    def check_create_outcome(self, lost_receipt):
        target = ARTIFACTS / ("create-unknown" if lost_receipt else "create-rejected")
        run = suite.Run(suite.parse_args(["--artifacts", str(target)]))

        class Server:
            exists = not lost_receipt
            commands = []

            def __enter__(self):
                return self

            def __exit__(self, *args):
                pass

            def create(self, name):
                self.commands.append(("CREATE", name))
                self.exists = True
                if lost_receipt:
                    raise TimeoutError("injected lost CREATE reply after server success")
                return "NO", [b"already exists"]

            def list(self, *, pattern):
                self.commands.append(("LIST", pattern))
                return "OK", [pattern.encode()] if self.exists else [None]

            def delete(self, name):
                raise AssertionError("must not delete an unowned mailbox")

        server = Server()
        with patch.object(suite, "remote", return_value=server):
            self.assertEqual(run.run(), 1)
        resources = json.loads((target / "resources.json").read_text())
        failure = json.loads((target / "failure.json").read_text())
        self.assertFalse((target / "report.json").exists())
        self.assertFalse(resources["created"])
        self.assertTrue(server.exists)
        self.assertEqual(resources["creation_state"], "unknown" if lost_receipt else "rejected")
        self.assertEqual(failure["partial_report"]["cleanup_complete"], not lost_receipt)
        self.assertEqual(
            [name for name, _ in server.commands],
            ["CREATE", "LIST"] if lost_receipt else ["CREATE"],
        )
        if lost_receipt:
            self.assertTrue(resources["unknown_mailbox_exists"])
        suite.atomic_json(
            target / "replay.json",
            {
                "type": "in-memory IMAP stub",
                "commands": server.commands,
                "unowned_mailbox_preserved": True,
                "no_real_mailbox_created": True,
            },
        )

    def test_unknown_create_remains_unresolved_without_ownership(self):
        self.check_create_outcome(lost_receipt=True)

    def test_explicit_create_rejection_never_deletes_existing_mailbox(self):
        self.check_create_outcome(lost_receipt=False)

    def test_first_hello_cancellation_reaps_actual_child(self):
        target = ARTIFACTS / "startup-interrupt"
        run = suite.Run(suite.parse_args(["--artifacts", str(target)]))

        def start_offline():
            run.profile = Path(
                tempfile.mkdtemp(prefix="heed-startup-interrupt-", dir=ROOT / ".cache")
            )
            run.database, run.config = run.profile / "heed.db", None
            run.manifest()
            run.start_core(False)

        run.execute = start_offline
        with patch.object(
            suite.cli.Core, "call", side_effect=KeyboardInterrupt("first hello cancelled")
        ):
            self.assertEqual(run.run(), 1)
        resources = json.loads((target / "resources.json").read_text())
        self.assertEqual(len(resources["core_pids"]), 1)
        self.assertIsNone(resources["profile"])
        with self.assertRaises(ProcessLookupError):
            os.kill(resources["core_pids"][0], 0)
        failure = json.loads((target / "failure.json").read_text())
        self.assertEqual(failure["failure"]["error_type"], "KeyboardInterrupt")
        self.assertTrue(failure["partial_report"]["cleanup_complete"])
        self.assertFalse((target / "report.json").exists())
        suite.atomic_json(
            target / "replay.json",
            {
                "actual_release_core_pid": resources["core_pids"][0],
                "child_reaped": True,
                "profile_removed": True,
            },
        )

    def test_append_receipts_cover_exact_batch_without_assuming_contiguity(self):
        self.assertEqual(suite.append_uids([b"[APPENDUID 42 5:7,9] done"], 4), (42, [5, 6, 7, 9]))
        for reply in (
            b"[APPENDUID 42 1:4294967295]",
            b"[APPENDUID 42 5:7,7]",
            b"[APPENDUID 42 5:6]",
            b"OK without receipt",
        ):
            with self.subTest(reply=reply), self.assertRaises(AssertionError):
                suite.append_uids([reply], 4)

    def test_completion_rejects_stale_idle_and_between_ranges(self):
        before = dict(generation=4, status_events=6, status_sequence=20)
        state = dict(
            generation=5,
            status_events=6,
            status_sequence=20,
            phase="idle",
            scan_in_progress=False,
            report={"inserted": 0},
        )
        self.assertFalse(suite.completed(before, state))
        state.update(status_events=7, status_sequence=21, phase="running")
        self.assertFalse(suite.completed(before, state))  # recent done, history has not started
        state.update(status_events=8, status_sequence=22, phase="idle")
        self.assertTrue(suite.completed(before, state))
        state.update(status_events=10, status_sequence=24)
        self.assertFalse(suite.completed(before, state))  # unexpected extra round

    def test_snapshot_cannot_mix_old_status_with_new_generation(self):
        with tempfile.TemporaryDirectory() as temp:
            database = Path(temp) / "snapshot.db"
            real_connect = sqlite3.connect
            with real_connect(database) as writer:
                writer.executescript("""
                    PRAGMA journal_mode=WAL;
                    CREATE TABLE sync_status(phase TEXT,last_report_json TEXT);
                    INSERT INTO sync_status VALUES('idle','{"inserted":0}');
                    CREATE TABLE change_log(sequence INTEGER,kind TEXT,entity_id TEXT);
                    INSERT INTO change_log VALUES(1,'sync_status_updated','scale-test');
                    INSERT INTO change_log VALUES(2,'sync_status_updated','scale-test');
                    CREATE TABLE mailboxes(sync_generation INTEGER,history_cursor_uid INTEGER,
                        scan_in_progress INTEGER,uidvalidity INTEGER,uidnext INTEGER);
                    INSERT INTO mailboxes VALUES(1,1,0,99,3);
                    CREATE TABLE mailbox_entries(active INTEGER,body TEXT);
                    INSERT INTO mailbox_entries VALUES(1,NULL);
                """)
                committed = []

                def connect(*args, **kwargs):
                    connection = real_connect(*args, **kwargs)

                    def interleave(sql):
                        if sql.startswith("SELECT sync_generation"):
                            writer.execute("UPDATE sync_status SET phase='running'")
                            writer.execute("UPDATE mailboxes SET sync_generation=2")
                            writer.execute(
                                "INSERT INTO change_log VALUES(3,'sync_status_updated','scale-test')"
                            )
                            writer.commit()
                            committed.append(True)

                    connection.set_trace_callback(interleave)
                    return connection

                with patch.object(suite.sqlite3, "connect", side_effect=connect):
                    state = suite.db_state(database)
                self.assertEqual(committed, [True])
                self.assertEqual(
                    (state["phase"], state["generation"], state["status_events"]), ("idle", 1, 2)
                )
                fresh = suite.db_state(database)
                self.assertEqual(
                    (fresh["phase"], fresh["generation"], fresh["status_events"]), ("running", 2, 3)
                )

    def test_reject_bad_parameters_before_creating_resources(self):
        for option, value in [
            ("--messages", "1"),
            ("--messages", "200001"),
            ("--deadline-seconds", "0"),
            ("--overall-seconds", "0"),
            ("--batch-size", "0"),
            ("--batch-size", "101"),
        ]:
            with (
                self.subTest(option=option, value=value),
                self.assertRaises(SystemExit),
                patch("sys.stderr"),
            ):
                suite.parse_args(["--artifacts", "/unused", option, value])

    def test_existing_artifacts_preserved(self):
        with tempfile.TemporaryDirectory() as temp:
            target = Path(temp)
            sentinel = target / "sentinel"
            sentinel.write_text("keep")
            with self.assertRaises(FileExistsError):
                suite.Artifacts(target)
            self.assertEqual(sentinel.read_text(), "keep")

    def test_atomic_publication_failure_is_not_success(self):
        with tempfile.TemporaryDirectory() as temp:
            run = object.__new__(suite.Run)
            run.art = suite.Artifacts(Path(temp) / "run")
            run.args = argparse.Namespace(overall_seconds=30)
            run.report = {}
            run.execute = lambda: None
            run.cleanup = lambda: []
            replace = os.replace

            def fail_report(source, destination):
                if destination.name == "report.json":
                    raise OSError("injected rename failure")
                return replace(source, destination)

            with patch.object(suite.os, "replace", side_effect=fail_report):
                self.assertEqual(run.run(), 1)
            self.assertFalse((run.art.path / "report.json").exists())
            self.assertEqual(
                json.loads((run.art.path / "failure.json").read_text())["failure"]["stage"],
                "publish",
            )

    def test_injected_failures_reap_children_and_preserve_other_mailbox(self):
        sentinel = "HeedScaleSentinel-" + uuid.uuid4().hex
        with suite.remote() as client:
            self.assertEqual(client.create(sentinel)[0], "OK")
        results = []
        try:
            for fault in ("prepare", "core", "monitor", "cleanup"):
                with self.subTest(fault=fault):
                    target = ARTIFACTS / fault
                    process = subprocess.run(
                        [
                            "python3",
                            str(ROOT / "scripts/benchmark-mailbox.py"),
                            "--messages",
                            "2050",
                            "--artifacts",
                            str(target),
                            "--fault",
                            fault,
                        ],
                        capture_output=True,
                        text=True,
                        timeout=90,
                    )
                    (ARTIFACTS / (fault + ".stderr.txt")).write_text(process.stderr)
                    self.assertEqual(process.returncode, 1, process.stderr)
                    self.assertTrue((target / "failure.json").exists())
                    self.assertFalse((target / "report.json").exists())
                    resources = json.loads((target / "resources.json").read_text())
                    self.assertIsNone(resources["profile"])
                    for pid in resources["core_pids"]:
                        with self.assertRaises(ProcessLookupError):
                            os.kill(pid, 0)
                    with suite.remote() as client:
                        kind, listed = client.list(pattern=resources["mailbox"])
                        self.assertEqual(kind, "OK")
                        exists = any(line for line in listed)
                        self.assertEqual(exists, fault == "cleanup")
                        if exists:
                            self.assertEqual(client.delete(resources["mailbox"])[0], "OK")
                        self.assertEqual(client.select(sentinel, readonly=True)[0], "OK")
                    results.append(
                        {
                            "fault": fault,
                            "exit_code": process.returncode,
                            "no_success_report": True,
                            "children_reaped": True,
                            "sentinel_preserved": True,
                            "manual_recovery": fault == "cleanup",
                        }
                    )
        finally:
            with suite.remote() as client:
                self.assertEqual(client.delete(sentinel)[0], "OK")
        suite.atomic_json(ARTIFACTS / "fault-results.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    ARTIFACTS = args.artifacts.resolve()
    ARTIFACTS.mkdir(parents=True, exist_ok=False)
    unittest.main(argv=[__file__], verbosity=2)
