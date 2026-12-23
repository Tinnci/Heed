#!/usr/bin/env python3
"""Lost UID STORE replies must be reconciled, never blindly resent (loopback)."""

import argparse
import importlib.util
import json
import os
import tempfile
import threading
import uuid
from pathlib import Path


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


recovery = module("recovery", "test-sync-recovery.py")
epoch = module("epoch", "test-uidvalidity-reset.py")
cli = epoch.cli


def exercise(port, applied):
    mailbox = "HeedSeenRecovery-" + uuid.uuid4().hex[:12]
    proxy = recovery.Proxy(port)
    worker = threading.Thread(target=proxy.serve_forever, daemon=True)
    worker.start()
    core = None

    def remote():
        client = recovery.background.imaplib.IMAP4("127.0.0.1", port, timeout=10)
        client.login("heed", "heed-test-password")
        return client

    def seen(uid):
        with remote() as client:
            client.select(mailbox, readonly=True)
            flags = client.uid("FETCH", str(uid), "(FLAGS)")[1][0]
            return b"\\Seen" in flags

    with remote() as client:
        assert client.create(mailbox)[0] == "OK"
        raw = (
            f"From: heed@localhost\r\nTo: heed@localhost\r\n"
            f"Message-ID: <{uuid.uuid4()}@localhost>\r\n"
            "Subject: Seen recovery\r\n\r\nRecovery body.\r\n"
        ).encode()
        assert client.append(mailbox, None, None, raw)[0] == "OK"
    try:
        with tempfile.TemporaryDirectory(prefix="heed-seen-recovery-") as temporary:
            database = Path(temporary) / "mail.db"
            config = Path(temporary) / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": "seen-recovery",
                        "host": "127.0.0.1",
                        "port": proxy.server_address[1],
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            epoch.await_value(
                lambda: core.call(
                    "get_sync_status", {"account_id": "seen-recovery", "mailbox": mailbox}
                ),
                lambda s: s and s["phase"] == "idle",
            )
            entry = core.call("list_messages")["items"][0]
            assert not seen(entry["uid"])
            proxy.arm("store_after" if applied else "store_before")
            command = {"command_id": "lost-store-reply", "entry_id": entry["id"], "seen": True}
            assert core.call("set_seen", command)["status"] == "pending"
            assert proxy.hit.wait(10), "STORE fault boundary not reached"
            unknown = epoch.await_value(
                lambda: core.call("get_operation", {"command_id": command["command_id"]}),
                lambda op: op["status"] == "outcome_unknown",
            )
            assert seen(entry["uid"]) == applied
            assert proxy.store_count == 1
            core.close()
            core = cli.Core(cli.DEFAULT_CORE, database, None)
            assert (
                core.call("get_operation", {"command_id": command["command_id"]})["status"]
                == "outcome_unknown"
            )
            core.close()
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            expected = "remote_confirmed" if applied else "conflict"
            resolved = epoch.await_value(
                lambda: core.call("get_operation", {"command_id": command["command_id"]}),
                lambda op: op["status"] == expected,
            )
            assert resolved["id"] == unknown["id"]
            assert core.call("set_seen", command)["id"] == unknown["id"]
            assert proxy.store_count == 1, "uncertain operation was blindly resent"
            assert seen(entry["uid"]) == applied
            core.close()
            core = cli.Core(cli.DEFAULT_CORE, database, None)
            assert (
                core.call("get_operation", {"command_id": command["command_id"]})["status"]
                == expected
            )
            assert proxy.store_count == 1
            print(
                json.dumps(
                    {
                        "port": port,
                        "server_applied": applied,
                        "unknown_survived_restart": True,
                        "resolved": expected,
                        "store_attempts": proxy.store_count,
                    }
                )
            )
    finally:
        try:
            if core is not None:
                core.close()
        finally:
            proxy.shutdown()
            proxy.server_close()
            worker.join(timeout=5)
            with remote() as client:
                assert client.delete(mailbox)[0] == "OK"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3143)
    args = parser.parse_args()
    os.environ["HEED_IMAP_PASSWORD"] = "heed-test-password"
    os.environ["HEED_POLL_SECONDS"] = "30"
    for applied in (True, False):
        exercise(args.port, applied)


if __name__ == "__main__":
    main()
