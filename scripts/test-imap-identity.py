#!/usr/bin/env python3
"""IMAP identity wiring, privacy and recovery against disposable loopback endpoints."""

import argparse
import hashlib
import itertools
import json
import os
import socketserver
import sqlite3
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")
PRIVATE = "PRIVATE_SENTINEL"
IDENTITY = 'ID ("name" "Heed" "version" "0.1.0")'
ENV = {
    **{k: v for k, v in os.environ.items() if not k.startswith("HEED_")},
    "HEED_IMAP_PASSWORD": "synthetic-password",
    "HEED_IMAP_READ_TIMEOUT_SECONDS": "1",
    "HEED_POLL_SECONDS": "3600",
}


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(4)
        trace = []
        self.server.traces.append(trace)
        self.wfile.write(b"* OK synthetic endpoint\r\n")
        while line := self.rfile.readline(8192):
            tag, command, *args = line.decode().strip().split()
            trace.append(command)
            if command == "ID":
                assert line.decode().strip().split(" ", 1)[1] == IDENTITY
            if command in ("CAPABILITY", "ID"):
                action = self.server.action if command == self.server.stage else "OK"
                if action.startswith("bye_"):
                    reply = f"* BYE {PRIVATE}\r\n"
                    if action != "bye_open":
                        reply += f"{tag} {action[4:]} done\r\n"
                    self.wfile.write(reply.encode())
                    continue  # Keep socket open: only the client can finish this connection.
                if action == "eof":
                    return
                if action == "timeout":
                    continue
                if action == "truncated":
                    self.wfile.write(
                        f'* ID ("name" "{PRIVATE}'.encode()
                        if command == "ID"
                        else f"* CAPABILITY {PRIVATE}".encode()
                    )
                    return
                if action == "malformed":
                    self.wfile.write(f"invalid {PRIVATE}\r\n".encode())
                    continue
                if action == "wrong_tag":
                    self.wfile.write(f"{PRIVATE} BAD wrong tag\r\n".encode())
                    continue
                if action in ("NO", "BAD"):
                    self.wfile.write(f"{tag} {action} {PRIVATE}\r\n".encode())
                    continue
                if command == "CAPABILITY":
                    reply = f"* CAPABILITY IMAP4rev1 {self.server.capabilities}\r\n"
                else:
                    # The final newline is literal data, not an independent BYE.
                    value = f"server\r\n* BYE {PRIVATE}\r\n"
                    reply = f'* ID ("name" {{{len(value)}}}\r\n{value} "version" NIL)\r\n'
                self.wfile.write((reply + f"{tag} OK done\r\n").encode())
            elif command == "LOGIN":
                self.wfile.write(f"{tag} OK login\r\n".encode())
            elif command == "LIST":
                self.wfile.write(f'* LIST () "/" "INBOX"\r\n{tag} OK list\r\n'.encode())
            elif command in ("EXAMINE", "SELECT"):
                self.wfile.write(
                    f"* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 2] next\r\n{tag} OK selected\r\n".encode()
                )
            elif command == "UID":
                operation = args[0]
                if operation == "SEARCH":
                    self.wfile.write(f"* SEARCH 1\r\n{tag} OK search\r\n".encode())
                elif operation == "STORE":
                    self.server.seen = "+FLAGS" in " ".join(args)
                    self.wfile.write(f"{tag} OK store\r\n".encode())
                elif operation == "FETCH":
                    flags = "\\Seen" if self.server.seen else ""
                    if "BODY" in " ".join(args):
                        raw = b"From: sender@example.test\r\nSubject: Synthetic\r\nMessage-ID: <identity@example.test>\r\nContent-Type: text/plain\r\n\r\nCached identity body.\r\n"
                        field = "BODY[HEADER]" if "HEADER" in " ".join(args) else "BODY[]"
                        self.wfile.write(
                            f"* 1 FETCH (UID 1 FLAGS ({flags}) {field} {{{len(raw)}}}\r\n".encode()
                            + raw
                            + f")\r\n{tag} OK fetch\r\n".encode()
                        )
                    else:
                        self.wfile.write(
                            f"* 1 FETCH (UID 1 FLAGS ({flags}))\r\n{tag} OK flags\r\n".encode()
                        )
                else:
                    raise AssertionError("unexpected UID command")
            elif command == "LOGOUT":
                self.wfile.write(f"* BYE closing\r\n{tag} OK logout\r\n".encode())
                return
            else:
                raise AssertionError("unexpected command")


@contextmanager
def endpoint(stage="ID", action="OK", capabilities="ID"):
    with Server(("127.0.0.1", 0), Handler) as server:
        server.stage, server.action, server.capabilities = stage, action, capabilities
        server.traces, server.seen, server.errors = [], False, []
        server.handle_error = lambda *args: server.errors.append("endpoint_error")
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(timeout=5)
            assert not thread.is_alive()
    assert not server.errors, server.errors


def seed(binary, folder, body="Cached identity body."):
    db = folder / "mail.db"
    fixture = folder / "fixture.json"
    fixture.write_text(
        json.dumps(
            {
                "account_id": "identity-test",
                "mailbox": "INBOX",
                "uidvalidity": 7,
                "uidnext": 2,
                "complete": True,
                "entries": [
                    {
                        "uid": 1,
                        "internal_date": 1700000000,
                        "sender": "sender@example.test",
                        "subject": "Synthetic",
                        "flags": [],
                        "body": body,
                    }
                ],
            }
        )
    )
    subprocess.run(
        [str(binary), "sync-fixture", str(db), str(fixture)],
        check=True,
        capture_output=True,
        timeout=10,
    )
    with sqlite3.connect(db) as connection:
        entry = connection.execute("SELECT id FROM mailbox_entries").fetchone()[0]
    return db, entry


def config(folder, server):
    path = folder / "imap.json"
    path.write_text(
        json.dumps(
            {
                "account_id": "identity-test",
                "mailbox": "INBOX",
                "host": "127.0.0.1",
                "port": server.server_address[1],
                "username": "synthetic",
                "transport": "local_plaintext",
            }
        )
    )
    return path


def snapshot(db):
    with sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True) as connection:
        connection.execute("BEGIN")
        return {
            name: connection.execute(f"SELECT * FROM {name} ORDER BY 1").fetchall()
            for name in (
                "mailboxes",
                "mailbox_entries",
                "operation_outbox",
                "interaction_events",
                "message_content",
            )
        }


def pending(binary, db, entry):
    core = cli.Core(binary, db, None)
    try:
        core.call("set_seen", {"entry_id": entry, "command_id": "identity-seen", "seen": True})
        core.call("record_interaction", {"entry_id": entry, "kind": "priority_up"})
    finally:
        core.close()


def invoke(binary, folder, stage, action, mode, capabilities="ID"):
    folder.mkdir()
    db, entry = seed(binary, folder, None if mode == "fetch-body" else "Cached identity body.")
    if mode == "flush-seen":
        pending(binary, db, entry)
    before = snapshot(db)
    with endpoint(stage, action, capabilities) as server:
        settings = config(folder, server)
        command = (
            [str(binary), mode] + ([] if mode == "probe-imap" else [str(db)]) + [str(settings)]
        )
        if mode == "fetch-body":
            command.append(entry)
        started = time.monotonic()
        result = subprocess.run(command, env=ENV, capture_output=True, text=True, timeout=8)
        elapsed = time.monotonic() - started
        success = action in ("OK", "NO", "BAD")
        assert (result.returncode == 0) == success, (stage, action, mode, result.stderr)
        assert PRIVATE not in result.stdout + result.stderr
        if not success:
            assert snapshot(db) == before, (
                "failed negotiation changed persistent mailbox/operation state"
            )
            expected = ["LOGIN", "CAPABILITY"] + (["ID"] if stage == "ID" else [])
            assert server.traces == [expected], server.traces
            expected_error = (
                "imap_sync_failed"
                if mode.startswith("sync-")
                else "IMAP client identification failed"
            )
            assert result.stderr.strip() == "heed-core: " + expected_error
            if action == "bye_open":
                assert elapsed < 0.8, "BYE waited for timeout"
        else:
            for trace in server.traces:
                assert trace.count("CAPABILITY") == 1
                wants_id = capabilities.lower() == "id" and not (
                    stage == "CAPABILITY" and action != "OK"
                )
                assert trace.count("ID") == int(wants_id)
                prefix = ["LOGIN", "CAPABILITY"] + (["ID"] if wants_id else [])
                assert trace[: len(prefix)] == prefix
                assert any(c in trace for c in ("LIST", "EXAMINE", "SELECT"))
            if mode == "probe-imap" and stage == "CAPABILITY" and action in ("NO", "BAD"):
                assert json.loads(result.stdout)["capabilities"] == []
            if mode == "flush-seen":
                assert json.loads(result.stdout)["status"] == "remote_confirmed" and server.seen
        return {
            "stage": stage,
            "action": action,
            "mode": mode,
            "capabilities": capabilities,
            "exit_code": result.returncode,
            "elapsed_seconds": round(elapsed, 3),
            "commands": server.traces,
            "diagnostics_redacted": True,
            "failure_preserved_state": not success,
        }


def wait(action, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        result = action()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError("worker state timeout")


def recovery(binary, folder):
    folder.mkdir()
    db, entry = seed(binary, folder)
    pending(binary, db, entry)
    before = snapshot(db)
    with endpoint("ID", "bye_OK") as server:
        settings = config(folder, server)
        with patch.dict(os.environ, ENV, clear=True):
            core = cli.Core(binary, db, settings)
        try:
            params = {"account_id": "identity-test", "mailbox": "INBOX"}

            def state(phase):
                s = core.call("get_sync_status", params)
                return s if s and s["phase"] == phase else None

            failed = wait(lambda: state("error"))
            assert failed["error_code"] == "imap_sync_failed"
            assert failed["next_attempt_at"] - failed["last_error_at"] == 10
            assert snapshot(db) == before
            assert core.call("get_message", {"id": entry})["body"] == "Cached identity body."
            assert any(r["id"] == entry for r in core.call("search", {"query": "Cached"}))
            assert (
                core.call("get_operation", {"command_id": "identity-seen"})["status"] == "pending"
            )
            assert not any(
                c in trace for trace in server.traces for c in ("SELECT", "EXAMINE", "UID")
            )
            failure_connections = len(server.traces)
            server.action = "OK"
            assert core.call("sync_now")["queued"]
            recovered = wait(lambda: state("idle"))
            operation = wait(
                lambda: (
                    op
                    if (op := core.call("get_operation", {"command_id": "identity-seen"}))["status"]
                    == "remote_confirmed"
                    else None
                )
            )
            after = snapshot(db)
            assert after["interaction_events"] == before["interaction_events"]
            assert core.call("get_message", {"id": entry})["body"] == "Cached identity body."
            assert core.call("search", {"query": "Cached"})
            assert server.seen and recovered["error_code"] is None
            return {
                "failed_phase": failed["phase"],
                "retry_seconds": 10,
                "cached_read_and_search": True,
                "pending_and_feedback_preserved": True,
                "failure_connections": failure_connections,
                "recovered_phase": recovered["phase"],
                "operation_status": operation["status"],
                "same_process": True,
            }
        finally:
            core.process.stdin.close()
            core.process.wait(timeout=5)
            diagnostics = core.process.stderr.read().decode()
            assert PRIVATE not in diagnostics
            core.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    binary = args.core.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    rows = []
    with tempfile.TemporaryDirectory(prefix="heed-identity-") as temporary:
        root = Path(temporary)
        for stage, action, mode in itertools.product(
            ("CAPABILITY", "ID"),
            (
                "OK",
                "NO",
                "BAD",
                "bye_OK",
                "bye_NO",
                "bye_BAD",
                "bye_open",
                "eof",
                "malformed",
                "truncated",
                "wrong_tag",
                "timeout",
            ),
            ("probe-imap", "sync-imap", "sync-incremental", "fetch-body", "flush-seen"),
        ):
            rows.append(invoke(binary, root / str(len(rows)), stage, action, mode))
        for caps in ("ID", "id", "Id", "IDLE", "XID", "AUTH=ID", ""):
            rows.append(
                invoke(binary, root / str(len(rows)), "CAPABILITY", "OK", "probe-imap", caps)
            )
        worker = recovery(binary, root / "worker")
    assert hashlib.sha256(binary.read_bytes()).hexdigest() == digest
    report = {
        "passed": True,
        "core_sha256": digest,
        "cases": rows,
        "worker": worker,
        "real_account": False,
        "temporary_resources_cleaned": True,
    }
    (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(
        json.dumps(
            {"passed": True, "cases": len(rows), "worker_recovered": True, "core_sha256": digest}
        )
    )


if __name__ == "__main__":
    main()
