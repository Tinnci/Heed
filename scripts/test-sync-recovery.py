#!/usr/bin/env python3
"""Replay disconnect and SIGKILL at a real IMAP FETCH boundary (loopback only)."""

import argparse
import json
import re
import select
import socket
import socketserver
import tempfile
import threading
import time
import uuid
from pathlib import Path

from script_modules import load_script

background = load_script("background", Path(__file__).with_name("test-background-sync.py"))


class Proxy(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, port):
        self.target_port = port
        self.fault = None
        self.store_count = 0
        self.hit = threading.Event()
        self.release = threading.Event()
        super().__init__(("127.0.0.1", 0), Relay)

    def arm(self, fault, *, skip_fetches=0, fetch_range=None):
        self.hit.clear()
        self.release.clear()
        self.fault = fault
        self.skip_fetches = skip_fetches
        self.fetch_range = fetch_range
        self.fetch_trace = []
        self.holding = threading.Event()
        self.hit_at = None

    def fetch_action(self, line):
        if b" UID FETCH " not in line.upper() or self.fault not in (
            "hold",
            "drop",
            "drop_persistent",
        ):
            return None
        sequence = line.split(b" ", 4)[3]
        eligible = self.fetch_range is None or (
            b"BODY.PEEK[HEADER]" in line.upper() and within_uid_range(sequence, self.fetch_range)
        )
        interrupted = eligible and not self.skip_fetches
        self.fetch_trace.append(
            {
                "uids": sequence.decode("ascii"),
                "eligible": eligible,
                "interrupted": interrupted,
                "fault": self.fault,
                "monotonic_seconds": time.monotonic(),
            }
        )
        if not eligible:
            return None
        if self.skip_fetches:
            self.skip_fetches -= 1
            return None
        fault = self.fault
        if fault != "drop_persistent":
            self.fault = None
        return fault


def within_uid_range(sequence, interval):
    """Match only explicit numeric UID sets wholly inside the requested range."""
    try:
        if not all(
            re.fullmatch(rb"[1-9][0-9]*(?::[1-9][0-9]*)?", item) for item in sequence.split(b",")
        ):
            return False
        parts = [list(map(int, item.split(b":"))) for item in sequence.split(b",")]
    except ValueError:
        return False
    return bool(parts) and all(
        1 <= len(part) <= 2 and all(interval[0] <= uid <= interval[1] for uid in part)
        for part in parts
    )


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            with socket.create_connection(
                ("127.0.0.1", self.server.target_port), timeout=5
            ) as upstream:
                upstream.settimeout(None)
                # These tests issue no literal-bearing client commands through the proxy.
                pending = b""
                while True:
                    ready, _, _ = select.select([self.request, upstream], [], [], 15)
                    if not ready:
                        return
                    for source in ready:
                        data = source.recv(65536)
                        if not data:
                            return
                        if source is upstream:
                            self.request.sendall(data)
                            continue
                        pending += data
                        while b"\r\n" in pending:
                            line, pending = pending.split(b"\r\n", 1)
                            if b" UID STORE " in line.upper():
                                self.server.store_count += 1
                                if self.server.fault in ("store_before", "store_after"):
                                    fault, self.server.fault = self.server.fault, None
                                    if fault == "store_after":
                                        upstream.sendall(line + b"\r\n")
                                        # Wait for the real server's tagged OK, but discard
                                        # all STORE responses so core cannot know the outcome.
                                        upstream.settimeout(10)
                                        tag = line.split(b" ", 1)[0]
                                        with upstream.makefile("rb") as response:
                                            while True:
                                                reply = response.readline()
                                                if not reply:
                                                    return
                                                if reply.startswith(tag + b" "):
                                                    if not reply.upper().startswith(
                                                        tag.upper() + b" OK"
                                                    ):
                                                        return
                                                    break
                                    self.server.hit.set()
                                    return
                            fault = self.server.fetch_action(line)
                            if fault is not None:
                                self.server.hit_at = time.monotonic()
                                if fault == "hold":
                                    self.server.holding.set()
                                self.server.hit.set()
                                if fault == "hold":
                                    self.server.release.wait(15)
                                    self.server.holding.clear()
                                return  # Close both sockets before forwarding FETCH.
                            upstream.sendall(line + b"\r\n")
        except OSError, TimeoutError:
            return


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3143)
    args = parser.parse_args()
    mailbox = "HeedRecovery-" + uuid.uuid4().hex[:12]
    account = "recovery-probe"

    def remote():
        client = background.imaplib.IMAP4("127.0.0.1", args.port, timeout=10)
        client.login("heed", background.PASSWORD)
        return client

    def status(core, phase):
        return background.await_status(core, account, mailbox, lambda s: s["phase"] == phase)

    def revision(core):
        changes = core.rpc("get_changes", {"limit": 1000})
        return max((c["sequence"] for c in changes), default=0)

    def completed_since(core, after):
        def finished(s):
            changes = core.rpc("get_changes", {"after_sequence": after, "limit": 1000})
            return (
                s["phase"] == "idle"
                and sum(c["kind"] == "sync_status_updated" for c in changes) >= 2
            )

        return background.await_status(core, account, mailbox, finished)

    def append(client, subject):
        raw = (
            f"From: heed@localhost\r\nTo: heed@localhost\r\n"
            f"Message-ID: <{uuid.uuid4()}@localhost>\r\nSubject: {subject}\r\n"
            "\r\nRecovery body.\r\n"
        ).encode()
        assert client.append(mailbox, None, None, raw)[0] == "OK"

    with remote() as client:
        assert client.create(mailbox)[0] == "OK"
        append(client, "Before interruption")
    proxy = Proxy(args.port)
    worker = threading.Thread(target=proxy.serve_forever, daemon=True)
    worker.start()
    core = None
    try:
        with tempfile.TemporaryDirectory(prefix="heed-recovery-") as temporary:
            database = Path(temporary) / "mail.db"
            config = Path(temporary) / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": account,
                        "host": "127.0.0.1",
                        "port": proxy.server_address[1],
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            core = background.Core(database, config)
            status(core, "idle")
            original = core.rpc("list_messages")["items"][0]
            core.rpc("fetch_body", {"id": original["id"]})
            original = core.rpc("list_messages")["items"][0]
            with remote() as client:
                append(client, "After interruption")
            proxy.arm("drop")
            core.rpc("sync_now")
            assert proxy.hit.wait(10), "FETCH boundary was not reached"
            failed = status(core, "error")
            assert failed["error_code"] == "imap_sync_failed"
            assert core.rpc("list_messages")["items"] == [original]
            assert (
                core.rpc("get_message", {"id": original["id"]})["body"].strip() == "Recovery body."
            )
            core.rpc("sync_now")
            status(core, "idle")
            entries = core.rpc("list_messages")["items"]
            assert len(entries) == 2
            identities = {e["id"] for e in entries}

            proxy.arm("hold")
            core.rpc("sync_now")
            assert proxy.hit.wait(10), "FETCH boundary was not reached"
            status(core, "running")
            before_restart = revision(core)
            core.process.kill()
            core.process.wait(timeout=5)
            for stream in (core.process.stdin, core.process.stdout, core.process.stderr):
                stream.close()
            core = None
            proxy.release.set()
            core = background.Core(database, config)
            completed_since(core, before_restart)
            assert {e["id"] for e in core.rpc("list_messages")["items"]} == identities
            assert (
                core.rpc("get_message", {"id": original["id"]})["body"].strip() == "Recovery body."
            )
            # Repeat a completed reconciliation; identity and cardinality remain stable.
            before_repeat = revision(core)
            core.rpc("sync_now")
            completed_since(core, before_repeat)
            assert {e["id"] for e in core.rpc("list_messages")["items"]} == identities
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "disconnect": "recovered",
                        "kill_during_fetch": "recovered",
                        "cached_body": "preserved",
                        "stable_identities": len(identities),
                    }
                )
            )
    finally:
        proxy.release.set()
        if core is not None:
            core.close()
        proxy.shutdown()
        proxy.server_close()
        worker.join(timeout=5)
        with remote() as client:
            assert client.delete(mailbox)[0] == "OK"


if __name__ == "__main__":
    main()
