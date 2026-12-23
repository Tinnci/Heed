#!/usr/bin/env python3
"""Interrupt page two after page one commits; deletions must wait for completion."""

import argparse
import json
import os
import sqlite3
import tempfile
import threading
import uuid
from pathlib import Path

from script_modules import load_script

seen = load_script("seen", Path(__file__).with_name("test-seen-recovery.py"))
cli, recovery, await_value = seen.cli, seen.recovery, seen.epoch.await_value


def exercise(port, fault):
    mailbox = "HeedPartial-" + uuid.uuid4().hex[:12]
    proxy = recovery.Proxy(port)
    worker = threading.Thread(target=proxy.serve_forever, daemon=True)
    worker.start()
    core = None

    def remote():
        client = recovery.background.imaplib.IMAP4("127.0.0.1", port, timeout=10)
        client.login("heed", "heed-test-password")
        return client

    def append(client, subject):
        raw = (
            f"From: heed@localhost\r\nTo: heed@localhost\r\n"
            f"Message-ID: <{uuid.uuid4()}@localhost>\r\nSubject: {subject}\r\n"
            "\r\nPartial sync body.\r\n"
        ).encode()
        assert client.append(mailbox, None, None, raw)[0] == "OK"

    def status():
        return core.call("get_sync_status", {"account_id": "partial-probe", "mailbox": mailbox})

    def entries():
        result, cursor = [], None
        while True:
            page = core.call("list_messages", {"limit": 100, "cursor": cursor})
            result.extend(page["items"])
            cursor = page["next_cursor"]
            if cursor is None:
                return result

    with remote() as client:
        assert client.create(mailbox)[0] == "OK"
        append(client, "Deleted remotely")
    try:
        with tempfile.TemporaryDirectory(prefix="heed-partial-") as temporary:
            database = Path(temporary) / "mail.db"
            config = Path(temporary) / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": "partial-probe",
                        "host": "127.0.0.1",
                        "port": proxy.server_address[1],
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            await_value(status, lambda s: s and s["phase"] == "idle")
            old = entries()[0]
            core.call("fetch_body", {"id": old["id"]})
            # Stop polling while building a mailbox requiring two 100-message pages.
            core.close()
            core = None
            with remote() as client:
                client.select(mailbox)
                assert (
                    client.uid("STORE", str(old["uid"]), "+FLAGS.SILENT", "(\\Deleted)")[0] == "OK"
                )
                assert client.expunge()[0] == "OK"
                for index in range(101):
                    append(client, f"New message {index}")
            proxy.arm(fault, skip_fetches=1)
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            assert proxy.hit.wait(15), "second FETCH not reached"
            await_value(
                status, lambda s: s and s["phase"] == ("error" if fault == "drop" else "running")
            )
            partial = entries()
            assert len(partial) == 101, len(partial)
            assert any(e["id"] == old["id"] for e in partial), (
                "deletion confirmed before complete scan"
            )
            committed = {e["uid"]: e["id"] for e in partial if e["id"] != old["id"]}
            assert len(committed) == 100, "first page did not commit before page two"
            assert (
                core.call("get_message", {"id": old["id"]})["body"].strip() == "Partial sync body."
            )
            if fault == "hold":
                core.process.kill()
                core.process.wait(timeout=5)
                for stream in (core.process.stdin, core.process.stdout, core.process.stderr):
                    stream.close()
            else:
                core.close()
            core = None
            proxy.release.set()
            # Verify durable incomplete-scan state with the writer stopped.
            with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as connection:
                assert connection.execute("SELECT scan_in_progress FROM mailboxes").fetchone() == (
                    1,
                )
            core = cli.Core(cli.DEFAULT_CORE, database, None)
            assert {e["id"] for e in entries()} == {e["id"] for e in partial}
            core.close()
            core = cli.Core(cli.DEFAULT_CORE, database, config)
            await_value(lambda: core.call("get_message", {"id": old["id"]}), lambda m: m is None)
            await_value(status, lambda s: s and s["phase"] == "idle")
            final = entries()
            assert len(final) == 101 and len({e["uid"] for e in final}) == 101
            assert all(e["id"] == committed[e["uid"]] for e in final if e["uid"] in committed)
            assert status()["last_report"]["deactivated"] == 1
            assert status()["last_report"]["inserted"] == 1
            print(
                json.dumps(
                    {
                        "port": port,
                        "fault": fault,
                        "committed_before_fault": 100,
                        "premature_deletions": 0,
                        "final_messages": len(final),
                        "committed_identities_preserved": True,
                    }
                )
            )
    finally:
        proxy.release.set()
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
    for fault in ("drop", "hold"):
        exercise(args.port, fault)


if __name__ == "__main__":
    main()
