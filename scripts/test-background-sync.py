#!/usr/bin/env python3
"""Exercise the core's background polling and RPC against local GreenMail."""

import argparse
import imaplib
import json
import os
import struct
import subprocess
import tempfile
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORE = ROOT / "target/debug/heed-core"
PASSWORD = "heed-test-password"


class Core:
    def __init__(self, database: Path, config: Path):
        self.process = subprocess.Popen(
            [str(CORE), "serve", str(database), str(config)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env={**os.environ, "HEED_IMAP_PASSWORD": PASSWORD, "HEED_POLL_SECONDS": "30"},
        )
        self.sequence = 0

    def rpc(self, method: str, params: dict | None = None) -> dict:
        self.sequence += 1
        request = json.dumps(
            {"jsonrpc": "2.0", "id": self.sequence, "method": method, "params": params or {}}
        ).encode()
        self.process.stdin.write(struct.pack(">I", len(request)) + request)
        self.process.stdin.flush()
        size = struct.unpack(">I", self.process.stdout.read(4))[0]
        response = json.loads(self.process.stdout.read(size))
        assert response["id"] == self.sequence, response
        assert "error" not in response, response
        return response["result"]

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=5)
        assert self.process.returncode == 0, self.process.stderr.read().decode()
        self.process.stdout.close()
        self.process.stderr.close()


def await_status(core: Core, account_id: str, mailbox: str, condition):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        status = core.rpc("get_sync_status", {"account_id": account_id, "mailbox": mailbox})
        if status and condition(status):
            return status
        time.sleep(0.1)
    raise AssertionError(f"timed out waiting for sync status: {status}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--port",
        type=int,
        default=3143,
        help="Local IMAP test server port (GreenMail 3143, Dovecot 3144)",
    )
    args = parser.parse_args()
    port = args.port
    if not CORE.exists():
        raise SystemExit("Run `cargo build -p heed-core` first.")
    mailbox = "HeedBackground-" + uuid.uuid4().hex[:12]
    account_id = "background-probe"
    with imaplib.IMAP4("127.0.0.1", port) as imap:
        imap.login("heed", PASSWORD)
        assert imap.create(mailbox)[0] == "OK"
    try:
        with tempfile.TemporaryDirectory(prefix="heed-background-") as temporary:
            folder = Path(temporary)
            database = folder / "mail.db"
            config = folder / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": account_id,
                        "host": "127.0.0.1",
                        "port": port,
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = Core(database, config)
            try:
                assert "sync_now" in core.rpc("hello")["capabilities"]
                baseline = await_status(core, account_id, mailbox, lambda s: s["phase"] == "idle")
                assert baseline["last_report"]["inserted"] == 0
                message_id = f"<{uuid.uuid4()}@localhost>"
                raw = (
                    f"From: heed@localhost\r\nTo: heed@localhost\r\n"
                    f"Message-ID: {message_id}\r\nSubject: Background probe\r\n"
                    "\r\nBackground body.\r\n"
                ).encode()
                with imaplib.IMAP4("127.0.0.1", port) as imap:
                    imap.login("heed", PASSWORD)
                    assert imap.append(mailbox, None, None, raw)[0] == "OK"
                assert core.rpc("sync_now")["queued"]
                synced = await_status(
                    core,
                    account_id,
                    mailbox,
                    lambda s: s["phase"] == "idle" and s["last_report"]["inserted"] == 1,
                )
                items = core.rpc("list_messages")["items"]
                assert len(items) == 1 and items[0]["subject"] == "Background probe"
                assert core.rpc("search", {"query": "Background"})
                assert core.rpc("fetch_body", {"id": items[0]["id"]})["changed"]
                assert (
                    core.rpc("get_message", {"id": items[0]["id"]})["body"].strip()
                    == "Background body."
                )
                assert not core.rpc("fetch_body", {"id": items[0]["id"]})["changed"]
                operation = core.rpc(
                    "set_seen",
                    {"command_id": "background-seen", "entry_id": items[0]["id"], "seen": True},
                )
                assert operation["status"] == "pending"
                deadline = time.monotonic() + 12
                while time.monotonic() < deadline:
                    operation = core.rpc("get_operation", {"command_id": "background-seen"})
                    if operation["status"] == "remote_confirmed":
                        break
                    time.sleep(0.1)
                assert operation["status"] == "remote_confirmed", operation
                with imaplib.IMAP4("127.0.0.1", port) as imap:
                    imap.login("heed", PASSWORD)
                    imap.select(mailbox)
                    flags = imap.uid("FETCH", str(items[0]["uid"]), "(FLAGS)")[1][0]
                    assert b"\\Seen" in flags, flags
                print(
                    json.dumps(
                        {
                            "port": port,
                            "startup": baseline["phase"],
                            "manual_wake": synced["phase"],
                            "inserted": synced["last_report"]["inserted"],
                            "rpc_messages": len(items),
                            "seen": operation["status"],
                        }
                    )
                )
            finally:
                core.close()

            bad_config = folder / "unreachable.json"
            bad_config.write_text(
                json.dumps(
                    {
                        "account_id": "unreachable-probe",
                        "host": "127.0.0.1",
                        "port": 39999,
                        "username": "heed",
                        "mailbox": "INBOX",
                        "transport": "local_plaintext",
                    }
                )
            )
            core = Core(database, bad_config)
            try:
                failed = await_status(
                    core, "unreachable-probe", "INBOX", lambda s: s["phase"] == "error"
                )
                assert failed["error_code"] == "imap_sync_failed"
                assert failed["next_attempt_at"] > failed["last_error_at"]
                assert core.rpc("hello")["schema_version"] == 7
                print(
                    json.dumps(
                        {
                            "unreachable_phase": failed["phase"],
                            "retry_seconds": failed["next_attempt_at"] - failed["last_error_at"],
                        }
                    )
                )
            finally:
                core.close()
    finally:
        with imaplib.IMAP4("127.0.0.1", port) as imap:
            imap.login("heed", PASSWORD)
            imap.delete(mailbox)


if __name__ == "__main__":
    main()
