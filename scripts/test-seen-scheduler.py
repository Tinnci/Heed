#!/usr/bin/env python3
"""Synthetic loopback IMAP and real-process Seen fairness/recovery checks."""

import argparse
import hashlib
import json
import os
import socketserver
import sqlite3
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("seen_cli", ROOT / "scripts/heed-cli.py")


class Peer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.guard = threading.Lock()
        self.seen = set()
        self.stores = []
        self.logins = 0
        self.examines = 0
        self.reject_login = False
        self.lose_store = False
        self.reject_fetch = False
        self.hold_store = None
        self.store_reached = threading.Event()


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(5)

        def send(data):
            self.wfile.write(data.encode())
            self.wfile.flush()

        send("* OK synthetic peer\r\n")
        try:
            while line := self.rfile.readline(4096):
                tag, command = line.decode().strip().split(" ", 1)
                upper = command.upper()
                with self.server.guard:
                    if upper.startswith("LOGIN "):
                        self.server.logins += 1
                        if self.server.reject_login:
                            send(f"{tag} NO [AUTHENTICATIONFAILED] private refusal text\r\n")
                            return
                    elif upper == "CAPABILITY":
                        send("* CAPABILITY IMAP4rev1\r\n")
                    elif upper.startswith("EXAMINE "):
                        self.server.examines += 1
                        send(f"{tag} NO synthetic sync disabled\r\n")
                        continue
                    elif upper.startswith("SELECT "):
                        send("* 100 EXISTS\r\n* OK [UIDVALIDITY 1] epoch\r\n")
                    elif upper.startswith("UID FETCH "):
                        uid = int(command.split()[2])
                        if uid == 1 and self.server.reject_fetch:
                            self.server.reject_fetch = False
                            send(f"{tag} NO synthetic read failure\r\n")
                            continue
                        flags = "\\Seen" if uid in self.server.seen else ""
                        send(f"* {uid} FETCH (UID {uid} FLAGS ({flags}))\r\n")
                    elif upper.startswith("UID STORE "):
                        uid = int(command.split()[2])
                        desired = "+FLAGS" in upper
                        self.server.stores.append((uid, desired))
                        if desired:
                            self.server.seen.add(uid)
                        else:
                            self.server.seen.discard(uid)
                        if self.server.hold_store is not None:
                            self.server.store_reached.set()
                            assert self.server.hold_store.wait(5), "held STORE not released"
                        if uid == 1 and self.server.lose_store:
                            self.server.lose_store = False
                            return  # Applied STORE, lost tagged response.
                    elif upper == "LOGOUT":
                        send(f"* BYE done\r\n{tag} OK done\r\n")
                        return
                    else:
                        raise AssertionError(command)
                    send(f"{tag} OK done\r\n")
        except OSError, ValueError:
            pass


class Case:
    def __init__(self, core, folder, count=3):
        self.core, self.folder = core, folder
        folder.mkdir()
        self.db = folder / "mail.db"
        self.peer = Peer()
        self.thread = threading.Thread(target=self.peer.serve_forever, daemon=True)
        self.thread.start()
        self.config = folder / "imap.json"
        self.config.write_text(
            json.dumps(
                dict(
                    account_id="a",
                    mailbox="INBOX",
                    host="127.0.0.1",
                    port=self.peer.server_address[1],
                    username="synthetic",
                    transport="local_plaintext",
                )
            )
        )
        fixture = folder / "fixture.json"
        fixture.write_text(
            json.dumps(
                dict(
                    account_id="a",
                    mailbox="INBOX",
                    uidvalidity=1,
                    uidnext=count + 1,
                    complete=True,
                    entries=[
                        dict(
                            uid=i,
                            internal_date=i,
                            sender="synthetic@example.test",
                            subject=f"fixture {i}",
                            body="cached",
                        )
                        for i in range(1, count + 1)
                    ],
                )
            )
        )
        self.run("sync-fixture", self.db, fixture)
        client = cli.Core(core, self.db, None)
        self.ids = {
            m["uid"]: m["id"] for m in client.call("list_messages", {"limit": 100})["items"]
        }
        client.close()

    def run(self, *args):
        env = dict(os.environ, HEED_IMAP_PASSWORD="synthetic", HEED_IMAP_READ_TIMEOUT_SECONDS="2")
        r = subprocess.run(
            [str(self.core), *map(str, args)], env=env, capture_output=True, timeout=30
        )
        assert r.returncode == 0, r.stderr.decode()
        return r.stdout.decode()

    def queue(self, commands):
        client = cli.Core(self.core, self.db, None)
        for command, uid, seen in commands:
            client.call("set_seen", dict(command_id=command, entry_id=self.ids[uid], seen=seen))
        client.close()

    def statuses(self):
        with sqlite3.connect(self.db) as db:
            return dict(db.execute("SELECT command_id,status FROM operation_outbox"))

    def flush(self):
        return self.run("flush-seen", self.db, self.config)

    def make_due(self):
        with sqlite3.connect(self.db) as db:
            db.execute("UPDATE seen_execution_attempts SET next_retry_at=0")
            db.execute("UPDATE seen_execution_accounts SET not_before=0")

    def close(self):
        self.peer.shutdown()
        self.peer.server_close()
        self.thread.join(timeout=3)


def await_value(action, predicate):
    end = time.monotonic() + 8
    while time.monotonic() < end:
        value = action()
        if predicate(value):
            return value
        time.sleep(0.02)
    raise AssertionError(("condition timed out", value))


def exercise(core):
    report = {}
    with tempfile.TemporaryDirectory(prefix="heed-seen-scheduler-") as temp:
        root = Path(temp)
        case = Case(core, root / "fairness")
        try:
            case.queue([("lost", 1, True), ("later-same-entry", 1, False), ("other", 2, True)])
            case.peer.lose_store = True
            case.flush()
            assert case.statuses() == {
                "lost": "outcome_unknown",
                "later-same-entry": "pending",
                "other": "remote_confirmed",
            }, case.statuses()
            assert case.peer.stores == [(1, True), (2, True)], case.peer.stores
            attempts = case.peer.logins
            case.flush()  # A fresh process must respect durable retry and FIFO.
            assert case.peer.logins == attempts
            case.queue([("third", 3, True)])
            case.make_due()
            case.peer.reject_fetch = True
            case.flush()
            assert case.statuses()["third"] == "remote_confirmed"
            assert case.statuses()["lost"] == "outcome_unknown"
            assert case.statuses()["later-same-entry"] == "pending"
            case.make_due()
            case.flush()
            assert all(s == "remote_confirmed" for s in case.statuses().values()), case.statuses()
            assert case.peer.stores == [(1, True), (2, True), (3, True), (1, False)], (
                case.peer.stores
            )
            report["unknown_read_only_fifo_and_cross_entry_progress"] = True
            report["durable_retry_survives_restart"] = True
        finally:
            case.close()
        case = Case(core, root / "crash", 1)
        process = None
        try:
            case.queue([("crashed-store", 1, True)])
            case.peer.hold_store = threading.Event()
            env = dict(
                os.environ, HEED_IMAP_PASSWORD="synthetic", HEED_IMAP_READ_TIMEOUT_SECONDS="2"
            )
            process = subprocess.Popen(
                [str(core), "flush-seen", str(case.db), str(case.config)],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            assert case.peer.store_reached.wait(5), "STORE never arrived"
            assert case.statuses()["crashed-store"] == "in_flight", case.statuses()
            process.kill()
            process.communicate(timeout=5)
            case.peer.hold_store.set()
            # Reopen offline: interrupted STORE becomes unknown, keeping receipt.
            client = cli.Core(core, case.db, None)
            assert (
                client.call("get_operation", dict(command_id="crashed-store"))["status"]
                == "outcome_unknown"
            )
            client.close()
            attempts = case.peer.logins
            case.flush()
            assert case.peer.logins == attempts, "crash reset durable deadline"
            case.make_due()
            case.flush()
            assert case.statuses()["crashed-store"] == "remote_confirmed"
            assert case.peer.stores == [(1, True)], case.peer.stores
            report["kill_after_store_recovers_unknown_without_resending"] = True
        finally:
            if process is not None and process.poll() is None:
                process.kill()
                process.communicate(timeout=5)
            if case.peer.hold_store is not None:
                case.peer.hold_store.set()
            case.close()
        case = Case(core, root / "auth")
        try:
            case.queue([(f"auth-{i}", i, True) for i in (1, 2, 3)])
            case.peer.reject_login = True
            output = case.flush()
            assert case.peer.logins == 1, case.peer.logins
            case.flush()
            assert case.peer.logins == 1
            assert all(s == "pending" for s in case.statuses().values())
            with sqlite3.connect(case.db) as db:
                assert (
                    db.execute("SELECT last_error_code FROM seen_execution_attempts").fetchone()[0]
                    == "imap_login_rejected"
                )
            assert "private refusal text" not in output
            case.peer.reject_login = False
            case.make_due()
            case.flush()
            assert all(s == "remote_confirmed" for s in case.statuses().values())
            report["login_rejection_has_durable_account_backoff"] = True
        finally:
            case.close()
        case = Case(core, root / "bounded", 20)
        try:
            case.queue([(f"bounded-{i}", i, True) for i in range(1, 21)])
            case.flush()
            assert list(case.statuses().values()).count("remote_confirmed") == 16, case.statuses()
            case.flush()
            assert all(s == "remote_confirmed" for s in case.statuses().values())
            report["batch_max_16_and_continues"] = True
        finally:
            case.close()
        case = Case(core, root / "runtime", 20)
        client = None
        try:
            old = os.environ.get("HEED_IMAP_PASSWORD")
            os.environ["HEED_IMAP_PASSWORD"] = "synthetic"
            case.queue([(f"backlog-{i}", i, True) for i in range(1, 21)])
            client = cli.Core(core, case.db, case.config)
            await_value(
                lambda: client.call("get_sync_status", dict(account_id="a", mailbox="INBOX")),
                lambda s: s and s["phase"] == "error",
            )
            assert case.peer.examines == 1
            await_value(lambda: len(case.peer.stores), lambda n: n == 20)
            for i in range(1, 21):
                await_value(
                    lambda: client.call("get_operation", dict(command_id=f"backlog-{i}")),
                    lambda op: op["status"] == "remote_confirmed",
                )
            report["runtime_continues_backlog_without_another_wake"] = True
            for i in (1, 2):
                command = f"runtime-{i}"
                client.call("set_seen", dict(command_id=command, entry_id=case.ids[i], seen=False))
                await_value(
                    lambda: client.call("get_operation", dict(command_id=command)),
                    lambda op: op["status"] == "remote_confirmed",
                )
            assert case.peer.examines == 1, case.peer.examines
            client.call("sync_now")
            await_value(lambda: case.peer.examines, lambda n: n == 2)
            report["seen_wakes_do_not_run_header_sync_explicit_sync_does"] = True
        finally:
            if client:
                client.close()
            if old is None:
                os.environ.pop("HEED_IMAP_PASSWORD", None)
            else:
                os.environ["HEED_IMAP_PASSWORD"] = old
            case.close()
        if os.name == "posix":
            case = Case(core, root / "owner-backlog", 20)
            client = None
            old = {
                name: os.environ.get(name)
                for name in ("HEED_IMAP_PASSWORD", "HEED_OWNER_IDLE_SECONDS")
            }
            try:
                case.queue([(f"owner-{i}", i, True) for i in range(1, 21)])
                case.peer.hold_store = threading.Event()
                os.environ.update(HEED_IMAP_PASSWORD="synthetic", HEED_OWNER_IDLE_SECONDS="1")
                client = cli.Core(core, case.db, case.config, shared=True)
                pid = client.call("hello")["core_pid"]
                assert case.peer.store_reached.wait(5)
                client.close()
                client = None
                time.sleep(1.3)
                os.kill(pid, 0)  # The in-flight STORE must retain its owner/profile.
                endpoint = (
                    Path(tempfile.gettempdir())
                    / f"heed-owner-{os.geteuid()}"
                    / (hashlib.sha256(os.fsencode(case.db.resolve())).hexdigest()[:32] + ".sock")
                )
                assert endpoint.exists()
                case.peer.hold_store.set()
                await_value(endpoint.exists, lambda exists: not exists)
                statuses = list(case.statuses().values())
                assert statuses.count("remote_confirmed") == 16, statuses
                assert statuses.count("pending") == 4, statuses
                # Opening offline proves that shutdown released the exclusive profile lock.
                client = cli.Core(core, case.db, None)
                client.close()
                client = None
                report["idle_owner_finishes_current_batch_and_releases_profile_with_backlog"] = True
            finally:
                if case.peer.hold_store is not None:
                    case.peer.hold_store.set()
                if client:
                    client.close()
                for name, value in old.items():
                    if value is None:
                        os.environ.pop(name, None)
                    else:
                        os.environ[name] = value
                case.close()
    return report


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--core", type=Path, required=True)
    a = p.parse_args()
    print(json.dumps(exercise(a.core.resolve()), sort_keys=True))
