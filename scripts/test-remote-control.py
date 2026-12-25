#!/usr/bin/env python3
"""Actual core, synthetic loopback IMAP: deadlines and safe cancellation."""

import argparse
import hashlib
import json
import os
import socket
import socketserver
import sqlite3
import struct
import subprocess
import tempfile
import threading
import time
import uuid
from contextlib import contextmanager
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
base = load_script("seen_test", ROOT / "scripts/test-seen-scheduler.py")


class Peer(base.Peer):
    def __init__(self):
        super().__init__()
        self.RequestHandlerClass = Handler
        self.scenario = "normal-seen"
        self.entered = threading.Event()
        self.sync_entered = threading.Event()


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(3)

        def send(text):
            self.wfile.write(text.encode())
            self.wfile.flush()

        def trickle(prefix):
            send(prefix)
            self.server.entered.set()
            if "BODY[HEADER]" in prefix:
                self.server.sync_entered.set()
            for _ in range(200):
                send(" ")
                time.sleep(0.02)

        peer = self.server
        try:
            if peer.scenario == "greeting":
                trickle("* OK slow greeting ")
                return
            send("* OK synthetic\r\n")
            while line := self.rfile.readline(4096):
                tag, command = line.decode().strip().split(" ", 1)
                upper = command.upper()
                if upper.startswith("LOGIN "):
                    peer.logins += 1
                elif upper == "CAPABILITY":
                    send("* CAPABILITY IMAP4rev1\r\n")
                elif upper.startswith("EXAMINE "):
                    peer.examines += 1
                    if peer.scenario not in ("sync-fetch", "normal-sync", "body") or (
                        peer.scenario == "body" and not self.body_connection
                    ):
                        send(f"{tag} NO background sync disabled\r\n")
                        continue
                    send("* 2 EXISTS\r\n* OK [UIDVALIDITY 1] epoch\r\n* OK [UIDNEXT 3] next\r\n")
                elif upper.startswith("SELECT "):
                    send("* 2 EXISTS\r\n* OK [UIDVALIDITY 1] epoch\r\n")
                elif upper.startswith("UID SEARCH "):
                    send("* SEARCH 1\r\n")
                elif "BODY.PEEK[HEADER]" in upper:
                    header = "From: fixture@example.test\r\nSubject: remote updated\r\n\r\n"
                    prefix = f'* 1 FETCH (UID 1 FLAGS () INTERNALDATE "01-Oct-2026 00:00:00 +0000" BODY[HEADER] {{{len(header)}}}\r\n'
                    if peer.scenario == "sync-fetch":
                        trickle(prefix)
                        return
                    send(prefix + header + ")\r\n")
                elif "RFC822.SIZE" in upper:
                    send("* 1 FETCH (UID 1 RFC822.SIZE 80)\r\n")
                elif "BODY.PEEK[]" in upper:
                    trickle("* 1 FETCH (UID 1 BODY[]<0> {80}\r\n")
                    return
                elif upper.startswith("UID FETCH "):
                    uid = int(command.split()[2])
                    if peer.scenario == "seen-before":
                        trickle(f"* {uid} FETCH (UID {uid} FLAGS (")
                        return
                    flags = "\\Seen" if uid in peer.seen else ""
                    send(f"* {uid} FETCH (UID {uid} FLAGS ({flags}))\r\n")
                elif upper.startswith("UID STORE "):
                    uid = int(command.split()[2])
                    desired = "+FLAGS" in upper
                    peer.stores.append((uid, desired))
                    if desired:
                        peer.seen.add(uid)
                    else:
                        peer.seen.discard(uid)
                    if peer.scenario == "seen-after":
                        trickle("* OK STORE acknowledgement withheld ")
                        return
                elif upper == "LOGOUT":
                    send(f"* BYE done\r\n{tag} OK done\r\n")
                    return
                else:
                    raise AssertionError(command)
                send(f"{tag} OK done\r\n")
        except OSError, ValueError:
            pass

    @property
    def body_connection(self):
        # The body fetch starts only after the initial failed sync has completed.
        return self.server.examines > 1


base.Peer = Peer


@contextmanager
def environment(**values):
    old = {k: os.environ.get(k) for k in values}
    os.environ.update(values)
    try:
        yield
    finally:
        for k, v in old.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v


class ParentControl:
    """Exercise the authenticated loopback channel independently of stdio."""

    def __init__(self):
        self.listener = socket.socket()
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(1)
        self.listener.settimeout(3)
        self.token = uuid.uuid4().hex
        self.connection = None
        self.sequence = 0

    def environment(self):
        return dict(
            HEED_CONTROL_ADDRESS=f"127.0.0.1:{self.listener.getsockname()[1]}",
            HEED_CONTROL_TOKEN=self.token,
        )

    def accept(self):
        self.connection, _ = self.listener.accept()
        self.connection.settimeout(2)
        assert self.read_exact(32) == self.token.encode(), "parent control authentication failed"

    def read_exact(self, size):
        data = b""
        while len(data) < size:
            chunk = self.connection.recv(size - len(data))
            assert chunk, "control channel ended unexpectedly"
            data += chunk
        return data

    def call(self, method, params=None):
        self.sequence += 1
        request = json.dumps(
            dict(jsonrpc="2.0", id=self.sequence, method=method, params=params or {})
        ).encode()
        self.connection.sendall(struct.pack(">I", len(request)) + request)
        size = struct.unpack(">I", self.read_exact(4))[0]
        assert 0 < size <= 4 * 1024 * 1024
        return base.cli.decode_reply(json.loads(self.read_exact(size)), self.sequence)

    def close(self):
        if self.connection:
            self.connection.close()
        self.listener.close()


def mail_facts(path):
    with sqlite3.connect(path) as db:
        return dict(
            profile_id=db.execute("SELECT profile_id FROM search_state WHERE id=1").fetchone()[0],
            intents=db.execute("SELECT count(*) FROM operation_outbox").fetchone()[0],
            submissions=db.execute("SELECT count(*) FROM submissions").fetchone()[0],
        )


def sync_status(client):
    return client.call("get_sync_status", dict(account_id="a", mailbox="INBOX"))


def run(core):
    report = {}
    with (
        tempfile.TemporaryDirectory(prefix="heed-remote-control-") as folder,
        environment(
            HEED_IMAP_PASSWORD="synthetic",
            HEED_IMAP_READ_TIMEOUT_SECONDS="3",
            HEED_OWNER_IDLE_SECONDS="1",
        ),
    ):
        root = Path(folder)
        case = base.Case(core, root / "deadline")
        client = None
        try:
            for variable in (
                "HEED_IMAP_OPERATION_TIMEOUT_SECONDS",
                "HEED_IMAP_READ_TIMEOUT_SECONDS",
            ):
                invalid = case.folder / (variable + ".db")
                env = dict(os.environ, **{variable: "invalid"})
                result = subprocess.run(
                    [str(core), "serve", str(invalid), str(case.config)],
                    env=env,
                    input=b"",
                    capture_output=True,
                    timeout=3,
                )
                assert result.returncode != 0 and not invalid.exists(), result.stderr
            report["invalid_budgets_reject_before_profile_or_network_open"] = True
            case.peer.scenario = "greeting"
            start = time.monotonic()
            with environment(HEED_IMAP_OPERATION_TIMEOUT_SECONDS="1"):
                client = base.cli.Core(core, case.db, case.config)
            status = base.await_value(
                lambda: sync_status(client), lambda s: s and s["phase"] == "error"
            )
            assert status["error_code"] == "imap_deadline_exceeded", status
            assert 0.8 < time.monotonic() - start < 2.5
            assert len(client.call("list_messages")["items"]) == 3
            report["trickling_greeting_obeys_whole_operation_deadline"] = True
        finally:
            if client:
                client.close()
            case.close()
        for after in (False, True):
            case = base.Case(core, root / ("after-store" if after else "before-store"))
            client = None
            try:
                case.queue([("cancelled-intent", 1, True)])
                case.peer.scenario = "seen-after" if after else "seen-before"
                client = base.cli.Core(core, case.db, case.config)
                assert case.peer.entered.wait(3)
                try:
                    client.call("cancel_remote_work", {"unexpected": True})
                    raise AssertionError("cancel accepted unknown parameters")
                except base.cli.CoreError as error:
                    assert error.code == "INVALID_ARGUMENT"
                started = time.monotonic()
                assert client.call("cancel_remote_work") == {"cancelled": 1}
                expected = "outcome_unknown" if after else "pending"
                base.await_value(
                    lambda: client.call("get_operation", dict(command_id="cancelled-intent")),
                    lambda op: op["status"] == expected,
                )
                assert time.monotonic() - started < 1
                # Pending can already be observed before STORE; allow the executor
                # to exit and then check that no delayed STORE slipped through.
                time.sleep(0.1)
                assert case.peer.stores == ([(1, True)] if after else [])
                assert client.call("cancel_remote_work") == {"cancelled": 0}
                client.close()
                client = None
                case.peer.scenario = "normal-seen"
                case.make_due()
                case.flush()
                assert case.statuses()["cancelled-intent"] == "remote_confirmed"
                assert case.peer.stores == [(1, True)], case.peer.stores
                report[
                    "cancel_after_store_preserves_unknown_without_resend"
                    if after
                    else "cancel_before_store_preserves_pending_without_write"
                ] = True
            finally:
                if client:
                    client.close()
                case.close()
        case = base.Case(core, root / "incomplete-range", 2)
        client = None
        try:
            case.peer.scenario = "sync-fetch"
            client = base.cli.Core(core, case.db, case.config)
            assert case.peer.entered.wait(3)
            assert client.call("cancel_remote_work") == {"cancelled": 1}
            status = base.await_value(lambda: sync_status(client), lambda s: s["phase"] == "error")
            assert status["error_code"] == "imap_cancelled", status
            assert len(client.call("list_messages")["items"]) == 2, (
                "incomplete range confirmed deletion"
            )
            case.peer.scenario = "normal-sync"
            client.call("sync_now")
            base.await_value(lambda: sync_status(client), lambda s: s["phase"] == "idle")
            assert len(client.call("list_messages")["items"]) == 1
            report["cancelled_fetch_cannot_finish_range_fresh_sync_can"] = True
        finally:
            if client:
                client.close()
            case.close()
        case = base.Case(core, root / "body-timeout", 2)
        client = None
        try:
            case.peer.scenario = "body"
            with environment(HEED_IMAP_OPERATION_TIMEOUT_SECONDS="1"):
                client = base.cli.Core(core, case.db, case.config)
            base.await_value(lambda: sync_status(client), lambda s: s["phase"] == "error")
            cached = client.call("get_message", {"id": case.ids[1]})
            started = time.monotonic()
            try:
                client.call("fetch_body", {"id": case.ids[1]})
                raise AssertionError("partial body accepted after deadline")
            except base.cli.CoreError as error:
                assert error.code == "REMOTE_TIMEOUT" and not error.retryable, (
                    error.code,
                    str(error),
                )
            assert 0.8 < time.monotonic() - started < 2.5
            assert client.call("get_message", {"id": case.ids[1]}) == cached
            report["body_deadline_is_typed_and_keeps_cached_source"] = True
        finally:
            if client:
                client.close()
            case.close()
        case = base.Case(core, root / "analysis-independent-control", 2)
        client = None
        worker = None
        errors = []
        control = ParentControl()
        try:
            case.peer.scenario = "body"
            with environment(**control.environment()):
                client = base.cli.Core(core, case.db, case.config)
            control.accept()
            base.await_value(lambda: sync_status(client), lambda status: status["phase"] == "error")
            cached = client.call("get_message", {"id": case.ids[1]})
            before = mail_facts(case.db)

            def blocked_fetch():
                try:
                    client.call("fetch_body", {"id": case.ids[1]})
                except base.cli.CoreError as error:
                    errors.append(error)

            worker = threading.Thread(target=blocked_fetch)
            worker.start()
            assert case.peer.entered.wait(3)
            assert worker.is_alive(), "expected data stdio to remain blocked in remote body fetch"
            started = time.monotonic()
            status = control.call("get_analysis_status")
            assert status["experimental"] is True and status["task"] == "email_summary_v2", status
            assert status["configured_model"] is None and status["active_job_id"] is None, status
            assert status["pending"] is False and status["automatic_requests"] is False, status
            assert status["automatic_processing"] is False, status
            assert status["asset_verification"] == "on_configuration_and_each_execution", status
            assert status["permission_boundary"] in (
                "linux_bubblewrap_required",
                "apple_foundation_models",
                "unavailable",
            ), (
                status
            )
            try:
                control.call("cancel_analysis_job", dict(job_id=str(uuid.uuid4())))
                raise AssertionError("missing analysis job cancellation accepted")
            except base.cli.CoreError as error:
                assert error.code == "NOT_FOUND", error.code
            assert time.monotonic() - started < 1, "analysis control waited for blocked data RPC"
            assert worker.is_alive(), (
                "analysis control unexpectedly interrupted unrelated mail fetch"
            )
            assert control.call("cancel_remote_work") == {"cancelled": 1}
            worker.join(timeout=2)
            assert not worker.is_alive() and len(errors) == 1
            assert errors[0].code == "REMOTE_CANCELLED", errors
            assert client.call("get_message", {"id": case.ids[1]}) == cached
            assert mail_facts(case.db) == before, "analysis controls changed profile or mail intent"
            assert case.peer.stores == [], "analysis controls issued a remote STORE"
            report[
                "analysis_status_and_missing_job_cancel_bypass_blocked_stdio_without_mail_mutation"
            ] = True
        finally:
            if worker and worker.is_alive():
                control.call("cancel_remote_work")
                worker.join(timeout=3)
            control.close()
            if client:
                client.close()
            case.close()
        if os.name == "posix":
            case = base.Case(core, root / "body", 2)
            client = other = None
            worker = None
            errors = []
            try:
                case.peer.scenario = "body"
                client = base.cli.Core(core, case.db, case.config, shared=True)
                base.await_value(lambda: sync_status(client), lambda s: s["phase"] == "error")
                other = base.cli.Core(core, case.db, None, shared=True)
                mismatch = subprocess.run(
                    [str(core), "serve-shared", str(case.db), str(case.config)],
                    env=dict(os.environ, HEED_IMAP_READ_TIMEOUT_SECONDS="1"),
                    input=b"",
                    capture_output=True,
                    timeout=3,
                )
                assert (
                    mismatch.returncode != 0 and b"OWNER_CONFIGURATION_MISMATCH" in mismatch.stderr
                ), mismatch.stderr
                report["shared_owner_timeout_configuration_is_bound"] = True
                cached = other.call("get_message", {"id": case.ids[1]})

                def fetch():
                    try:
                        client.call("fetch_body", {"id": case.ids[1]})
                    except base.cli.CoreError as error:
                        errors.append(error)

                worker = threading.Thread(target=fetch)
                worker.start()
                assert case.peer.entered.wait(3)
                case.peer.scenario = "sync-fetch"
                other.call("sync_now")
                assert case.peer.sync_entered.wait(3)
                started = time.monotonic()
                cli = subprocess.run(
                    [
                        "python3",
                        str(ROOT / "scripts/heed-cli.py"),
                        "--core",
                        str(core),
                        "--db",
                        str(case.db),
                        "--shared-core",
                        "tasks",
                        "cancel",
                    ],
                    capture_output=True,
                    timeout=5,
                )
                assert cli.returncode == 0, cli.stderr
                assert json.loads(cli.stdout) == {"cancelled": 2}, cli.stdout
                worker.join(timeout=1)
                assert not worker.is_alive() and len(errors) == 1
                assert errors[0].code == "REMOTE_CANCELLED" and not errors[0].retryable
                assert time.monotonic() - started < 1.5
                assert other.call("get_message", {"id": case.ids[1]}) == cached, (
                    "partial body was published"
                )
                assert len(other.call("list_messages")["items"]) == 2
                report["shared_cli_cancel_covers_two_tasks_and_keeps_cached_source"] = True
            finally:
                if other:
                    other.call("cancel_remote_work")
                if worker:
                    worker.join(timeout=3)
                if client:
                    client.close()
                if other:
                    other.close()
                endpoint = (
                    Path(tempfile.gettempdir())
                    / f"heed-owner-{os.geteuid()}"
                    / (hashlib.sha256(os.fsencode(case.db.resolve())).hexdigest()[:32] + ".sock")
                )
                base.await_value(endpoint.exists, lambda exists: not exists)
                case.close()
    return report


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--core", type=Path, required=True)
    a = p.parse_args()
    print(json.dumps(run(a.core.resolve()), sort_keys=True))
