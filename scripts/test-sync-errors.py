#!/usr/bin/env python3
"""Bounded loopback protocol refusals through the actual core and read-only CLI."""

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
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
recovery = load_script("login_recovery", ROOT / "scripts/test-login-recovery.py")


class Endpoint(socketserver.TCPServer):
    allow_reuse_address = True


PRIVATE = b"private-user-password-<b>sentinel</b>-\x1b[31m"


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(3)
        self.server.connections += 1
        connection = self.server.connections
        if self.server.action == "greeting_no":
            self.wfile.write(b"* NO " + PRIVATE + b"\r\n")
            return
        self.wfile.write(b"* OK synthetic test endpoint\r\n")
        action = self.server.action
        while line := self.rfile.readline(4096):
            tag, command, *rest = line.split()
            command = command.upper()
            if command == b"LOGIN":
                if action == "hold_success":
                    self.server.entered.set()
                    if not self.server.release.wait(3):
                        return
                if action == "stall":
                    time.sleep(1.5)
                    return
                if action == "drop":
                    return
                if action == "bye":
                    self.wfile.write(b"* BYE " + PRIVATE + b"\r\n")
                    return
                if action == "malformed":
                    self.wfile.write(b"invalid " + PRIVATE + b"\r\n")
                    return
                if action == "untagged_no":
                    self.wfile.write(b"* NO " + PRIVATE + b"\r\n")
                    return
                if action == "wrong_tag":
                    self.wfile.write(b"wrong NO " + PRIVATE + b"\r\n")
                    return
                reject = {
                    "plain_no": b" NO ",
                    "login_no": b" NO [AUTHENTICATIONFAILED] ",
                    "policy_no": b" NO [UNAVAILABLE] ",
                    "bad": b" BAD ",
                }.get(action)
                if action == "second_login_no" and connection == 2:
                    reject = b" NO "
                if reject:
                    self.wfile.write(tag + reject + PRIVATE + b"\r\n")
                    return
                self.wfile.write(tag + b" OK logged in\r\n")
            elif command == b"CAPABILITY":
                self.wfile.write(b"* CAPABILITY IMAP4rev1\r\n" + tag + b" OK capability\r\n")
            elif command == b"EXAMINE":
                if action == "examine_no":
                    self.wfile.write(tag + b" NO " + PRIVATE + b"\r\n")
                    return
                if action in ["success", "hold_success"]:
                    self.wfile.write(
                        b"* 0 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 1] next\r\n"
                        + tag
                        + b" OK selected\r\n"
                    )
                    continue
                self.wfile.write(
                    b"* 1 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n"
                    + (b"" if action == "second_login_no" else b"* OK [UIDNEXT 2] next\r\n")
                    + tag
                    + b" OK selected\r\n"
                )
            elif command == b"LOGOUT":
                self.wfile.write(b"* BYE closing\r\n" + tag + b" OK logout\r\n")
                return
            elif command == b"UID" and rest[0].upper() == b"SEARCH":
                if action == "search_no":
                    self.wfile.write(tag + b" NO " + PRIVATE + b"\r\n")
                    return
                self.wfile.write(
                    (
                        b"* SEARCH\r\n"
                        if action in ["success", "hold_success"]
                        else b"* SEARCH 1\r\n"
                    )
                    + tag
                    + b" OK search\r\n"
                )
            elif command == b"UID" and rest[0].upper() == b"FETCH":
                self.wfile.write(tag + b" NO " + PRIVATE + b"\r\n")
                return
            else:
                raise AssertionError("unexpected command in synthetic endpoint")


def worker_case(core, root, env, action):
    """Same worker: natural retry, running clears guidance, recovery resets delay."""
    diagnostics = []
    with Endpoint(("127.0.0.1", 0), Handler) as server:
        server.action, server.connections = action, 0
        server.entered, server.release = threading.Event(), threading.Event()
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            config, database = root / (action + "-worker.json"), root / (action + "-worker.db")
            params = {"account_id": "worker", "mailbox": "INBOX"}
            config.write_text(
                json.dumps(
                    {
                        **params,
                        "host": "127.0.0.1",
                        "port": server.server_address[1],
                        "username": "synthetic-user",
                        "transport": "local_plaintext",
                    }
                )
            )
            expected = "imap_login_rejected" if action == "plain_no" else "imap_sync_failed"
            with patch.dict(
                os.environ,
                {**env, "HEED_POLL_SECONDS": "30", "HEED_IMAP_READ_TIMEOUT_SECONDS": "3"},
                clear=True,
            ):
                with recovery.running(
                    core, database, config, "synthetic-password-sentinel", diagnostics
                ) as client:
                    first = recovery.wait_status(client, params, lambda s: s["phase"] == "error")
                    second = recovery.wait_status(
                        client,
                        params,
                        lambda s: (
                            s["phase"] == "error"
                            and s["next_attempt_at"] - s["last_error_at"] == 20
                        ),
                    )
                    assert first["error_code"] == second["error_code"] == expected
                    assert first["next_attempt_at"] - first["last_error_at"] == 10
                    assert second["last_error_at"] >= first["next_attempt_at"]
                    server.action = "hold_success"
                    assert client.call("sync_now")["queued"]
                    assert server.entered.wait(3)
                    running = client.call("get_sync_status", params)
                    assert (
                        running["phase"] == "running"
                        and running["error_code"] is None
                        and running["next_attempt_at"] is None
                    )
                    server.release.set()
                    recovered = recovery.wait_status(client, params, lambda s: s["phase"] == "idle")
                    assert recovered["error_code"] is None and recovered["last_error_at"] is None
                    assert recovered["next_attempt_at"] - recovered["last_success_at"] == 30
                    server.action = action
                    assert client.call("sync_now")["queued"]
                    reset = recovery.wait_status(client, params, lambda s: s["phase"] == "error")
                    assert reset["next_attempt_at"] - reset["last_error_at"] == 10
            assert "private-user-password" not in "".join(diagnostics)
            return {
                "case": action,
                "first": first,
                "second": second,
                "running": running,
                "recovered": recovered,
                "reset": reset,
                "diagnostics": diagnostics,
            }
        finally:
            server.release.set()
            server.shutdown()
            thread.join(timeout=5)
            assert not thread.is_alive()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    core = args.core.resolve(strict=True)
    core_digest = hashlib.sha256(core.read_bytes()).hexdigest()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    env = {key: value for key, value in os.environ.items() if not key.startswith("HEED_")}
    env["HEED_IMAP_PASSWORD"] = "synthetic-password-sentinel"
    env["HEED_IMAP_READ_TIMEOUT_SECONDS"] = "1"
    rows = []
    with tempfile.TemporaryDirectory(prefix="heed-sync-errors-") as temp:
        root = Path(temp)
        actions = [
            "plain_no",
            "login_no",
            "policy_no",
            "bad",
            "bye",
            "drop",
            "stall",
            "wrong_tag",
            "untagged_no",
            "malformed",
            "examine_no",
            "search_no",
            "fetch_no",
            "second_login_no",
            "greeting_no",
        ]
        for action, mode, baseline in itertools.product(
            actions, ["scan", "incremental", "cli"], [False, True]
        ):
            if action == "second_login_no" and mode == "scan":
                continue
            with Endpoint(("127.0.0.1", 0), Handler) as server:
                server.action, server.connections = action, 0
                worker = threading.Thread(target=server.serve_forever)
                worker.start()
                try:
                    config = root / "imap.json"
                    config.write_text(
                        json.dumps(
                            {
                                "account_id": "error-test",
                                "host": "127.0.0.1",
                                "port": server.server_address[1],
                                "username": "synthetic-user",
                                "mailbox": "INBOX",
                                "transport": "local_plaintext",
                            }
                        )
                    )
                    db = root / (action + "-" + mode + "-" + str(baseline) + ".db")
                    if baseline:
                        fixture = root / "fixture.json"
                        fixture.write_text(
                            json.dumps(
                                {
                                    "account_id": "error-test",
                                    "mailbox": "INBOX",
                                    "uidvalidity": 7,
                                    "uidnext": 2,
                                    "complete": True,
                                    "entries": [],
                                }
                            )
                        )
                        subprocess.run(
                            [str(core), "sync-fixture", str(db), str(fixture)],
                            check=True,
                            capture_output=True,
                            timeout=10,
                        )
                    base = [
                        "python3",
                        str(ROOT / "scripts/heed-cli.py"),
                        "--core",
                        str(core),
                        "--db",
                        str(db),
                        "--config",
                        str(config),
                    ]
                    command = (
                        base + ["sync"]
                        if mode == "cli"
                        else [
                            str(core),
                            "sync-imap" if mode == "scan" else "sync-incremental",
                            str(db),
                            str(config),
                        ]
                    )
                    started = time.monotonic()
                    failed = subprocess.run(
                        command, env=env, capture_output=True, text=True, timeout=10
                    )
                    elapsed = time.monotonic() - started
                    assert failed.returncode != 0
                    expected = (
                        "imap_login_rejected"
                        if action in ["plain_no", "login_no", "policy_no", "second_login_no"]
                        else "imap_sync_failed"
                    )
                    assert expected in failed.stderr, (action, mode, failed.stderr)
                    assert "private-user-password" not in failed.stdout + failed.stderr
                    assert "synthetic-password-sentinel" not in failed.stdout + failed.stderr
                    if action == "stall":
                        assert 1 <= elapsed < 1.5, (
                            "socket timeout must happen before endpoint closes"
                        )
                    connections = server.connections

                    def status(*options):
                        result = subprocess.run(
                            base + ["status", *options],
                            env=env,
                            capture_output=True,
                            text=True,
                            timeout=10,
                        )
                        assert result.returncode == 0, result.stderr
                        assert "private-user-password" not in result.stdout + result.stderr
                        return json.loads(result.stdout)

                    raw = status()
                    explained = status("--explain")
                    contract = json.loads((ROOT / "shared/sync-errors.json").read_text())
                    if mode == "scan":
                        assert raw is None and explained == {
                            "status": None,
                            "meaning_version": 1,
                            "meaning": None,
                        }
                    else:
                        assert raw["phase"] == "error" and raw["error_code"] == expected, raw
                        assert raw == explained["status"] and raw["next_attempt_at"] is None
                        assert explained["meaning"] == contract["errors"][expected]
                        with sqlite3.connect(db) as connection:
                            assert connection.execute(
                                "SELECT error_code FROM sync_status"
                            ).fetchone() == (expected,)
                        for code in [None, "", "future", "constructor", "__proto__"]:
                            with sqlite3.connect(db) as connection:
                                connection.execute("UPDATE sync_status SET error_code=?", (code,))
                            assert status("--explain")["meaning"] == contract["unknown"]
                        for phase in ["idle", "future"]:
                            with sqlite3.connect(db) as connection:
                                connection.execute("UPDATE sync_status SET phase=?", (phase,))
                            assert status("--explain")["meaning"] is None
                        # Existing offline core startup recovery converts persisted running to interrupted.
                        with sqlite3.connect(db) as connection:
                            connection.execute("UPDATE sync_status SET phase='running'")
                        assert (
                            status("--explain")["meaning"]
                            == contract["errors"]["process_interrupted"]
                        )
                    assert server.connections == connections, "status/explain must not reconnect"
                    if action == "second_login_no":
                        assert connections == 2
                    rows.append(
                        {
                            "case": action,
                            "mode": mode,
                            "baseline": baseline,
                            "code": expected,
                            "failure_exit": failed.returncode,
                            "elapsed_seconds": elapsed,
                            "stderr": failed.stderr,
                            "diagnostics_redacted": True,
                            "read_only_status": True,
                            "connections": connections,
                        }
                    )
                finally:
                    server.shutdown()
                    worker.join(timeout=5)
                    assert not worker.is_alive()
        workers = [worker_case(core, root, env, action) for action in ["plain_no", "bad"]]
    assert hashlib.sha256(core.read_bytes()).hexdigest() == core_digest, (
        "core changed during replay"
    )
    report = {
        "core_sha256": core_digest,
        "cases": rows,
        "workers": workers,
        "real_account": False,
        "temporary_resources_cleaned": True,
    }
    (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
