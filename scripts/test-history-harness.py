#!/usr/bin/env python3
"""Checks the actual history replay's predicates, proxy selection and cleanup."""

import argparse
import json
import os
import shutil
import sqlite3
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

history = load_script("history", Path(__file__).with_name("test-history-sync.py"))


class Checks(unittest.TestCase):
    def test_proxy_range_header_skip_and_default(self):
        proxy = history.recovery.Proxy(3144)
        try:
            for value in (b"1000:1002", b"1001:*", b"+1001", b"1_001", b"1001,,1002"):
                self.assertFalse(history.recovery.within_uid_range(value, (1001, 2000)))
            self.assertTrue(history.recovery.within_uid_range(b"1001,1900:1902", (1001, 2000)))
            proxy.arm("hold", skip_fetches=1, fetch_range=(1001, 2000))
            for line in (
                b"a UID STORE 1001 +FLAGS (\\Seen)",
                b"a UID FETCH 2207 (BODY.PEEK[HEADER])",
                b"a UID FETCH 1001 (BODY.PEEK[])",
            ):
                self.assertIsNone(proxy.fetch_action(line))
                self.assertEqual(proxy.skip_fetches, 1)
            self.assertIsNone(proxy.fetch_action(b"a UID FETCH 1001,1003:1101 (BODY.PEEK[HEADER])"))
            self.assertEqual(
                proxy.fetch_action(b"a UID FETCH 1102:1201 (BODY.PEEK[HEADER])"), "hold"
            )
            proxy.arm("drop", skip_fetches=1)
            self.assertIsNone(proxy.fetch_action(b"a UID FETCH 1 (BODY.PEEK[])"))
            self.assertEqual(proxy.fetch_action(b"a UID FETCH 2 (BODY.PEEK[])"), "drop")
            proxy.arm("drop_persistent")
            for _ in range(2):
                self.assertEqual(
                    proxy.fetch_action(b"a UID FETCH 1 (BODY.PEEK[HEADER])"), "drop_persistent"
                )
        finally:
            proxy.server_close()

    def test_new_attempt_not_old_idle_interval_gap_or_extra_attempt(self):
        before = dict(events=4, generation=3)
        after = dict(events=4, generation=3, phase="idle", incomplete=False, report={})
        self.assertFalse(history.completed_attempt(before, after))
        after.update(events=5, generation=4, phase="running")
        self.assertFalse(history.completed_attempt(before, after))
        after.update(events=6, generation=5, phase="idle")
        self.assertTrue(history.completed_attempt(before, after))
        after.update(events=8, generation=7)
        self.assertFalse(history.completed_attempt(before, after))

    def test_snapshot_is_not_mixed_across_concurrent_commit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "db"
            connect = sqlite3.connect
            writer = connect(path)
            try:
                writer.executescript("""PRAGMA journal_mode=WAL;
                CREATE TABLE mailboxes(uidvalidity,uidnext,sync_generation,history_cursor_uid,scan_in_progress);
                INSERT INTO mailboxes VALUES(10,3206,3,1001,0);
                CREATE TABLE sync_status(phase,last_report_json,error_code);
                INSERT INTO sync_status VALUES('idle','{}',NULL);
                CREATE TABLE change_log(kind); INSERT INTO change_log VALUES('sync_status_updated');""")
                triggered = []

                def reader(*args, **kwargs):
                    db = connect(*args, **kwargs)

                    def during(sql):
                        if sql.startswith("SELECT phase"):
                            writer.execute(
                                "UPDATE mailboxes SET sync_generation=4,scan_in_progress=1"
                            )
                            writer.execute("UPDATE sync_status SET phase='running'")
                            writer.execute("INSERT INTO change_log VALUES('sync_status_updated')")
                            writer.commit()
                            triggered.append(True)

                    db.set_trace_callback(during)
                    return db

                with patch.object(history.sqlite3, "connect", side_effect=reader):
                    state = history.snapshot(path)
                self.assertEqual(triggered, [True])
                self.assertEqual(
                    (state["generation"], state["phase"], state["events"]), (3, "idle", 1)
                )
                self.assertEqual(history.snapshot(path)["phase"], "running")
            finally:
                writer.close()

    def replay_failure(self, name, hook, extra_patch=None):
        target = ARTIFACTS / name
        args = argparse.Namespace(port=3144, core=history.cli.DEFAULT_CORE)
        if extra_patch:
            with extra_patch, self.assertRaises(RuntimeError):
                history.exercise(args, "drop", target, hook)
        else:
            with self.assertRaises(RuntimeError):
                history.exercise(args, "drop", target, hook)
        self.assertFalse((target / "report.json").exists())
        self.assertTrue((target / "failure.json").exists())
        return json.loads((target / "resources.json").read_text())

    def test_early_initialization_failure_cleans_profile(self):
        def fail(stage):
            raise RuntimeError("injected initialization failure")

        resources = self.replay_failure("early", fail)
        self.assertIsNone(resources["profile"])
        self.assertEqual(resources["core_pids"], [])

    def test_cleanup_failure_retains_exact_resource_for_recovery(self):
        def fail(stage):
            raise RuntimeError("injected initialization failure")

        resources = self.replay_failure(
            "cleanup",
            fail,
            patch.object(history.shutil, "rmtree", side_effect=OSError("injected cleanup failure")),
        )
        self.assertTrue(Path(resources["profile"]).exists())
        try:
            failure = json.loads((ARTIFACTS / "cleanup/failure.json").read_text())
            self.assertFalse(failure["partial"]["cleanup_complete"])
        finally:
            shutil.rmtree(resources["profile"])
        history.scale.atomic_json(
            ARTIFACTS / "cleanup/recovery.json", {"profile": resources["profile"], "removed": True}
        )

    def test_publication_failure_never_leaves_success(self):
        target = ARTIFACTS / "publish"
        target.mkdir()
        replace = os.replace

        def fail(source, destination):
            if destination.name == "report.json":
                raise OSError("injected publication failure")
            return replace(source, destination)

        with (
            patch.object(history.scale.os, "replace", side_effect=fail),
            self.assertRaises(OSError),
        ):
            history.publish(target, {"complete": True})
        self.assertFalse((target / "report.json").exists())
        self.assertTrue((target / "failure.json").exists())

    def test_first_hello_cancellation_reaps_real_core(self):
        class FakeImap:
            next_uid = 1

            def __init__(self, *args, **kwargs):
                pass

            def __enter__(self):
                return self

            def __exit__(self, *args):
                pass

            def login(self, *args):
                pass

            def create(self, *args):
                return "OK", []

            def capability(self):
                return "OK", [b"UIDPLUS"]

            def append(self, *args):
                uid = self.next_uid
                self.next_uid += 1
                return "OK", [f"[APPENDUID 10 {uid}]".encode()]

            def select(self, *args, **kwargs):
                return "OK", [b"3205"]

            def response(self, name):
                return name, [b"10" if name == "UIDVALIDITY" else b"3206"]

            def uid(self, *args):
                return "OK", [b" ".join(str(i).encode() for i in range(1, 3206))]

            def delete(self, *args):
                return "OK", []

        with (
            patch.object(history.imaplib, "IMAP4", FakeImap),
            patch.object(history.cli.Core, "call", side_effect=KeyboardInterrupt("first hello")),
        ):
            resources = self.replay_failure("hello", lambda stage: None)
        self.assertEqual(len(resources["core_pids"]), 1)
        with self.assertRaises(ProcessLookupError):
            os.kill(resources["core_pids"][0], 0)
        self.assertIsNone(resources["profile"])
        history.scale.atomic_json(
            ARTIFACTS / "hello/replay.json",
            {"imap": "stub", "core": "actual binary", "pid_reaped": True},
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    ARTIFACTS = args.artifacts.resolve()
    ARTIFACTS.mkdir(parents=True, exist_ok=False)
    unittest.main(argv=[__file__], verbosity=2)
