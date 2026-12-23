#!/usr/bin/env python3
"""A connected server that stops replying must time out without losing cached mail."""

import argparse
import json
import os
import tempfile
import threading
import time
import uuid
from pathlib import Path

from script_modules import load_script

seen = load_script("seen", Path(__file__).with_name("test-seen-recovery.py"))
cli, recovery, await_value = seen.cli, seen.recovery, seen.epoch.await_value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3143)
    args = parser.parse_args()
    os.environ["HEED_IMAP_PASSWORD"] = "heed-test-password"
    os.environ["HEED_POLL_SECONDS"] = "30"
    os.environ["HEED_IMAP_READ_TIMEOUT_SECONDS"] = "2"
    mailbox = "HeedStall-" + uuid.uuid4().hex[:12]
    proxy = recovery.Proxy(args.port)
    worker = threading.Thread(target=proxy.serve_forever, daemon=True)
    worker.start()
    core = None

    def remote():
        client = recovery.background.imaplib.IMAP4("127.0.0.1", args.port, timeout=10)
        client.login("heed", "heed-test-password")
        return client

    with remote() as client:
        assert client.create(mailbox)[0] == "OK"
        assert (
            client.append(
                mailbox,
                None,
                None,
                b"From: heed@localhost\r\nSubject: Stalled sync\r\n\r\nCached body.\r\n",
            )[0]
            == "OK"
        )
    try:
        with tempfile.TemporaryDirectory(prefix="heed-stall-") as temporary:
            folder = Path(temporary)
            config = folder / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": "stall",
                        "host": "127.0.0.1",
                        "port": proxy.server_address[1],
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = cli.Core(cli.DEFAULT_CORE, folder / "mail.db", config)

            def status():
                return core.call("get_sync_status", {"account_id": "stall", "mailbox": mailbox})

            await_value(status, lambda s: s and s["phase"] == "idle")
            entry = core.call("list_messages")["items"][0]
            core.call("fetch_body", {"id": entry["id"]})
            proxy.arm("hold")  # Keeps the socket open for 15s unless explicitly released.
            started = time.monotonic()
            core.call("sync_now")
            assert proxy.hit.wait(5)
            failed = await_value(status, lambda s: s and s["phase"] == "error")
            elapsed = time.monotonic() - started
            assert elapsed < 10, (
                "proxy closure, rather than read timeout, may have ended the command"
            )
            assert failed["error_code"] == "imap_sync_failed"
            assert failed["next_attempt_at"] > failed["last_error_at"]
            assert core.call("get_message", {"id": entry["id"]})["body"].strip() == "Cached body."
            proxy.release.set()
            core.call("sync_now")
            await_value(status, lambda s: s and s["phase"] == "idle")
            assert core.call("list_messages")["items"][0]["id"] == entry["id"]
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "read_timeout_seconds": 2,
                        "error_after_seconds": round(elapsed, 2),
                        "cached_read": True,
                        "recovered": True,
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


if __name__ == "__main__":
    main()
