#!/usr/bin/env python3
"""Real-server mailbox recreation must not reuse local identity or pending intent."""

import argparse
import imaplib
import json
import os
import sqlite3
import tempfile
import time
import uuid
from pathlib import Path

from script_modules import load_script

cli = load_script("cli", Path(__file__).with_name("heed-cli.py"))


def await_value(read, predicate):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        value = read()
        if predicate(value):
            return value
        time.sleep(0.05)
    raise AssertionError(f"timed out: {value}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3143)
    args = parser.parse_args()
    os.environ["HEED_IMAP_PASSWORD"] = "heed-test-password"
    os.environ["HEED_POLL_SECONDS"] = "30"
    mailbox = "HeedEpoch-" + uuid.uuid4().hex[:12]
    message_id = f"<{uuid.uuid4()}@localhost>"
    core = None

    def remote():
        client = imaplib.IMAP4("127.0.0.1", args.port, timeout=10)
        client.login("heed", "heed-test-password")
        return client

    def populate(client, body):
        assert client.create(mailbox)[0] == "OK"
        raw = (
            f"From: heed@localhost\r\nTo: heed@localhost\r\nMessage-ID: {message_id}\r\n"
            f"Subject: Epoch probe\r\n\r\n{body}\r\n"
        ).encode()
        assert client.append(mailbox, None, None, raw)[0] == "OK"
        assert client.select(mailbox, readonly=True)[0] == "OK"
        validity = int(client.response("UIDVALIDITY")[1][0])
        uid = int(client.uid("SEARCH", None, "ALL")[1][0])
        return validity, uid

    with remote() as client:
        old_epoch, old_uid = populate(client, "Old epoch body.")
    try:
        with tempfile.TemporaryDirectory(prefix="heed-epoch-") as temporary:
            database = Path(temporary) / "mail.db"
            config = Path(temporary) / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": "epoch-probe",
                        "host": "127.0.0.1",
                        "port": args.port,
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            old = await_value(lambda: core.call("list_messages")["items"], bool)[0]
            core.call("fetch_body", {"id": old["id"]})
            core.call("record_interaction", {"entry_id": old["id"], "kind": "opened"})
            core.close()
            core = cli.Core(cli.DEFAULT_CORE, database, None)
            # Queue while offline so the old intent cannot reach either mailbox yet.
            pending = core.call(
                "set_seen", {"command_id": "old-epoch-seen", "entry_id": old["id"], "seen": True}
            )
            assert pending["status"] == "pending"
            core.close()
            core = None
            # Some servers derive epochs from seconds; force recreation in a later second.
            time.sleep(1.1)
            with remote() as client:
                assert client.delete(mailbox)[0] == "OK"
                new_epoch, new_uid = populate(client, "New epoch body.")
            assert new_epoch != old_epoch, "server did not change UIDVALIDITY"
            assert new_uid == old_uid, "test requires reuse of the numeric UID"
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            reset = await_value(
                lambda: core.call(
                    "get_sync_status", {"account_id": "epoch-probe", "mailbox": mailbox}
                ),
                lambda s: s and s["phase"] == "idle" and s["last_report"]["uidvalidity_reset"],
            )
            assert reset["last_report"]["deactivated"] == 1
            entries = core.call("list_messages")["items"]
            assert len(entries) == 1
            new = entries[0]
            assert new["id"] != old["id"] and new["uid"] == old["uid"]
            assert not new["body_cached"] and "\\Seen" not in new["flags"]
            assert core.call("get_message", {"id": old["id"]}) is None
            assert core.call("get_message", {"id": new["id"]})["body"] is None
            conflict = await_value(
                lambda: core.call("get_operation", {"command_id": "old-epoch-seen"}),
                lambda op: op["status"] == "conflict",
            )
            assert conflict["entry_id"] == old["id"]
            with remote() as client:
                client.select(mailbox, readonly=True)
                flags = client.uid("FETCH", str(new_uid), "(FLAGS)")[1][0]
                assert b"\\Seen" not in flags, flags
            core.call("fetch_body", {"id": new["id"]})
            assert core.call("get_message", {"id": new["id"]})["body"].strip() == "New epoch body."
            core.close()
            core = cli.Core(cli.DEFAULT_CORE, database, None)
            assert core.call("get_message", {"id": new["id"]})["body"].strip() == "New epoch body."
            assert (
                core.call("get_operation", {"command_id": "old-epoch-seen"})["status"] == "conflict"
            )
            core.close()
            core = None
            # Read-only evidence: user history remains attached to the obsolete identity.
            with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as connection:
                events = connection.execute(
                    "SELECT entry_id, kind FROM interaction_events"
                ).fetchall()
                assert (old["id"], "opened") in events
                assert not any(entry_id == new["id"] for entry_id, _ in events)
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "uid_reused": new_uid,
                        "epoch_changed": True,
                        "identity_replaced": True,
                        "old_seen": "conflict",
                        "new_message_unread": True,
                        "event_identity_preserved": True,
                        "offline_new_body": True,
                    }
                )
            )
    finally:
        try:
            if core is not None:
                core.close()
        finally:
            with remote() as client:
                assert client.delete(mailbox)[0] == "OK"


if __name__ == "__main__":
    main()
