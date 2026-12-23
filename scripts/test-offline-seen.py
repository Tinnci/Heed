#!/usr/bin/env python3
"""Queue Seen/Unseen offline, restart, then reconnect and verify remote flags."""

import argparse
import json
import os
import tempfile
import uuid
from pathlib import Path

from script_modules import load_script

epoch = load_script("epoch", Path(__file__).with_name("test-uidvalidity-reset.py"))
cli, await_value = epoch.cli, epoch.await_value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3143)
    args = parser.parse_args()
    os.environ["HEED_IMAP_PASSWORD"] = "heed-test-password"
    mailbox = "HeedOfflineSeen-" + uuid.uuid4().hex[:12]
    core = None

    def remote():
        client = epoch.imaplib.IMAP4("127.0.0.1", args.port, timeout=10)
        client.login("heed", "heed-test-password")
        return client

    def remote_seen(uid):
        with remote() as client:
            client.select(mailbox, readonly=True)
            return b"\\Seen" in client.uid("FETCH", str(uid), "(FLAGS)")[1][0]

    with remote() as client:
        assert client.create(mailbox)[0] == "OK"
        assert (
            client.append(
                mailbox,
                None,
                None,
                b"From: heed@localhost\r\nSubject: Offline operation\r\n\r\nOffline body.\r\n",
            )[0]
            == "OK"
        )
    try:
        with tempfile.TemporaryDirectory(prefix="heed-offline-seen-") as temporary:
            folder = Path(temporary)
            database, config = folder / "mail.db", folder / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": "offline-seen",
                        "host": "127.0.0.1",
                        "port": args.port,
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            entry = await_value(lambda: core.call("list_messages")["items"], bool)[0]
            core.call("fetch_body", {"id": entry["id"]})
            core.close()
            core = None
            for desired in (True, False):
                assert remote_seen(entry["uid"]) != desired
                core = cli.Core(cli.DEFAULT_CORE, database, None)
                params = {
                    "command_id": f"offline-{desired}",
                    "entry_id": entry["id"],
                    "seen": desired,
                }
                queued = core.call("set_seen", params)
                assert queued["status"] == "pending"
                assert core.call("set_seen", params)["id"] == queued["id"]
                projected = core.call("get_message", {"id": entry["id"]})
                assert ("\\Seen" in projected["flags"]) == desired
                assert projected["body"].strip() == "Offline body."
                assert remote_seen(entry["uid"]) != desired
                core.close()
                core = cli.Core(cli.DEFAULT_CORE, database, None)
                pending = core.call("get_entry_operation", {"id": entry["id"]})
                assert pending["id"] == queued["id"] and pending["status"] == "pending"
                assert (
                    "\\Seen" in core.call("get_message", {"id": entry["id"]})["flags"]
                ) == desired
                core.close()
                core = cli.Core(cli.DEFAULT_CORE, database, config)
                confirmed = await_value(
                    lambda: core.call("get_operation", {"command_id": params["command_id"]}),
                    lambda operation: operation["status"] == "remote_confirmed",
                )
                assert confirmed["id"] == queued["id"]
                assert remote_seen(entry["uid"]) == desired
                core.close()
                core = None
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "offline_seen": "confirmed_after_restart",
                        "offline_unseen": "confirmed_after_restart",
                        "cached_body": True,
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
