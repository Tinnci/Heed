#!/usr/bin/env python3
"""Offline guardrail tests. Never reads real settings/credentials or opens sockets."""

import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from real_trial_reading import ReadOnlyOracle, parse_flags, reading_trial, restore_trial_seen


class TrialTest(unittest.TestCase):
    def test_flags_reject_missing_duplicate_and_literal(self):
        self.assertEqual(
            parse_flags([b"1 (UID 8 FLAGS (\\Recent \\Seen custom))"]), {8: {b"\\seen", b"custom"}}
        )
        for data in ([b"1 (FLAGS ())"], [b"1 (UID 8 FLAGS ())"] * 2, [(b"1 (UID 8)", b"private")]):
            with self.assertRaises(RuntimeError):
                parse_flags(data)

    def test_oracle_only_uses_readonly_commands_and_checks_epoch(self):
        class Connection:
            def login(self, *args):
                pass

            def capability(self):
                return "OK", [b"IMAP4RADIO ID"]

            def _simple_command(self, *args):
                self.id_command = args
                return "OK", []

            def select(self, mailbox, readonly):
                self.selection = mailbox, readonly
                return "OK", [b"1"]

            def response(self, code):
                return code, [b"42"]

            def uid(self, *args):
                if args == ("SEARCH", None, "ALL"):
                    return "OK", [b"8"]
                if args == ("FETCH", b"8", "(UID FLAGS)"):
                    return "OK", [b"1 (UID 8 FLAGS ())"]
                if args == ("FETCH", "8", "(UID BODY.PEEK[])"):
                    return "OK", [(b"1 (UID 8 BODY[] {3}", b"abc"), b")"]
                raise AssertionError("unexpected_or_mutating_command")

            def logout(self):
                pass

        connection = Connection()
        with patch("real_trial_reading.imaplib.IMAP4_SSL", return_value=connection) as connect:
            oracle = ReadOnlyOracle(
                {"host": "fixture.invalid", "port": 993, "username": "fixture"}, "fixture"
            )
            self.assertEqual(connection.id_command, ("ID", '("name" "Heed" "version" "0.1.0")'))
            self.assertEqual(oracle.snapshot(42), {8: set()})
            self.assertEqual(connection.selection, ("INBOX", True))
            self.assertEqual(oracle.body(8), b"abc")
            self.assertEqual(connect.call_count, 1)
            self.assertEqual(oracle.snapshot(42), {8: set()})
            self.assertEqual(
                connect.call_count,
                2,
                "a repeated EXAMINE must use a fresh authenticated connection",
            )
            with self.assertRaisesRegex(RuntimeError, "oracle_epoch_changed"):
                oracle.snapshot(43)
            oracle.close()

    def test_restore_rejects_unknown_operation_before_connect_or_click(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "reading-recovery.json").write_text(
                json.dumps(
                    {
                        "gui_toggle_requests": 1,
                        "entry_id": "one",
                        "uid": 8,
                        "uidvalidity": 42,
                        "original_seen": False,
                    }
                )
            )
            database = root / "heed.db"
            with closing(sqlite3.connect(database)) as db:
                db.executescript(
                    "CREATE TABLE operation_outbox(status TEXT); INSERT INTO operation_outbox VALUES('outcome_unknown');"
                )
            with patch("real_trial_reading.ReadOnlyOracle") as oracle:
                with self.assertRaisesRegex(RuntimeError, "restore_existing_pending_operation"):
                    restore_trial_seen(
                        database,
                        root,
                        {},
                        "fixture",
                        {},
                        get=None,
                        click=None,
                        wait=None,
                        capture=None,
                    )
                oracle.assert_not_called()

    def run_fixture(
        self, *, original_seen=False, fail_reply=False, unexpected_other_flag=False, pending=False
    ):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            database = root / "heed.db"
            connection = sqlite3.connect(database)
            self.addCleanup(connection.close)
            connection.executescript("""
                CREATE TABLE mailboxes(id TEXT,account_id TEXT,server_name TEXT);
                INSERT INTO mailboxes VALUES('box','fixture','INBOX');
                CREATE TABLE mailbox_entries(id TEXT,mailbox_id TEXT,uid INTEGER,uidvalidity INTEGER,
                    body TEXT,flags TEXT,active INTEGER,internal_date INTEGER,subject TEXT,sender TEXT);
                INSERT INTO mailbox_entries VALUES('one','box',8,42,NULL,'[]',1,2,'title','sender');
                INSERT INTO mailbox_entries VALUES('two','box',9,42,NULL,'[]',1,1,'other','sender');
                CREATE TABLE operation_outbox(entry_id TEXT,desired_state TEXT,status TEXT);
                CREATE TABLE message_content(entry_id TEXT,raw_mime BLOB,fetched_at INTEGER);
                CREATE TABLE interaction_events(entry_id TEXT,kind TEXT);
                CREATE VIRTUAL TABLE entries_fts USING fts5(subject,sender,body);
                INSERT INTO entries_fts VALUES('title','sender',NULL);
                INSERT INTO entries_fts VALUES('other','sender',NULL);
            """)
            if original_seen:
                connection.execute(
                    "UPDATE mailbox_entries SET flags=? WHERE id=?", (json.dumps(["\\Seen"]), "one")
                )
            if pending:
                connection.execute(
                    "INSERT INTO operation_outbox VALUES('one','seen','outcome_unknown')"
                )
            connection.commit()
            original = {8: {b"\\seen"} if original_seen else set(), 9: set()}
            remote = {uid: set(flags) for uid, flags in original.items()}
            state = {
                "query": "",
                "list": ["one", "two"],
                "body": "",
                "seen": original_seen,
                "clicks": 0,
            }
            self.oracle_created = False

            class Oracle:
                def snapshot(self, epoch):
                    return {uid: set(flags) for uid, flags in remote.items()}

                def body(self, uid):
                    return b"fixture MIME"

                def close(self):
                    pass

            def factory(settings, password):
                self.oracle_created = True
                return Oracle()

            def get(selector, field=None):
                return {
                    "#reader-body": state["body"],
                    "#list-message": "没有找到匹配的邮件。",
                    "#seen-button": True
                    if field == "enabled"
                    else ("标为未读" if state["seen"] else "标为已读"),
                    "#operation-state": "服务器已确认目标已读状态。",
                }[selector]

            def click(selector):
                if selector == "#search-form button":
                    state["list"] = (
                        [
                            row[0]
                            for row in connection.execute(
                                """SELECT e.id FROM entries_fts
                        JOIN mailbox_entries e ON e.rowid=entries_fts.rowid WHERE entries_fts MATCH ?""",
                                (state["query"],),
                            )
                        ]
                        if state["query"]
                        else ["one", "two"]
                    )
                elif selector == "#seen-button":
                    state["seen"] = not state["seen"]
                    state["clicks"] += 1
                    if state["seen"]:
                        remote[8].add(b"\\seen")
                    else:
                        remote[8].discard(b"\\seen")
                    connection.execute(
                        "INSERT INTO operation_outbox VALUES(?,?,?)",
                        (
                            "one",
                            "seen" if state["seen"] else "unseen",
                            "outcome_unknown" if fail_reply else "remote_confirmed",
                        ),
                    )
                    connection.commit()
                    if unexpected_other_flag:
                        remote[9].add(b"\\flagged")
                    if fail_reply:
                        raise RuntimeError("webdriver_failure")
                else:
                    state["body"] = "uniquebodyword contents"
                    connection.execute(
                        "UPDATE mailbox_entries SET body=? WHERE id='one'", (state["body"],)
                    )
                    if not connection.execute("SELECT 1 FROM message_content").fetchone():
                        connection.execute(
                            "INSERT INTO message_content VALUES('one',?,1)", (b"fixture MIME",)
                        )
                    connection.execute(
                        "UPDATE entries_fts SET body=? WHERE rowid=1", (state["body"],)
                    )
                    connection.execute("INSERT INTO interaction_events VALUES('one','opened')")
                    connection.commit()

            def fill(selector, value):
                state["query"] = value

            def execute(script):
                return state["list"]

            def wait(action, code, seconds=45):
                result = action()
                if not result:
                    raise RuntimeError(code)
                return result

            report = {}
            try:
                reading_trial(
                    database,
                    root,
                    {"account_id": "fixture"},
                    "fixture",
                    report,
                    get=get,
                    click=click,
                    fill=fill,
                    execute=execute,
                    wait=wait,
                    capture=lambda name: None,
                    oracle_factory=factory,
                )
            except RuntimeError as error:
                if not (fail_reply or unexpected_other_flag or pending):
                    raise
                self.assertIn(
                    str(error),
                    (
                        "webdriver_failure",
                        "reading_remote_flags_mismatch",
                        "reading_existing_pending_operation",
                    ),
                )
            if pending:
                self.assertFalse(self.oracle_created)
                self.assertEqual(state["clicks"], 0)
                return
            recovery = json.loads((root / "reading-recovery.json").read_text())
            self.assertEqual((root / "reading-recovery.json").stat().st_mode & 0o777, 0o600)
            facts = report["reading_seen"]
            self.assertNotIn("uniquebodyword", json.dumps(report))
            if fail_reply or unexpected_other_flag:
                self.assertEqual(
                    state["clicks"], 1, "never blindly retry a lost or mismatched reply"
                )
                self.assertFalse(facts["completed"])
                self.assertFalse(recovery["original_flags_restored"])
                self.assertTrue(facts["recovery_review_required"])
            else:
                self.assertEqual(remote, original)
                self.assertEqual(state["clicks"], 2)
                self.assertTrue(facts["completed"])
                self.assertTrue(facts["original_flags_restored"])
                self.assertTrue(recovery["original_flags_restored"])

    def test_unseen_roundtrip(self):
        self.run_fixture()

    def test_seen_roundtrip(self):
        self.run_fixture(original_seen=True)

    def test_lost_reply_stops_without_second_toggle(self):
        self.run_fixture(fail_reply=True)

    def test_unrelated_message_flag_change_is_failure(self):
        self.run_fixture(unexpected_other_flag=True)

    def test_pending_operation_blocks_before_oracle(self):
        self.run_fixture(pending=True)


if __name__ == "__main__":
    unittest.main()
