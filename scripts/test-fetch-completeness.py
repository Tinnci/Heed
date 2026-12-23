#!/usr/bin/env python3
"""Real core against a bounded synthetic IMAP endpoint returning partial FETCH OK."""

import argparse
import hashlib
import json
import os
import socketserver
import sqlite3
import subprocess
import tempfile
import threading
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")


class Endpoint(socketserver.TCPServer):
    allow_reuse_address = True


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(5)
        self.wfile.write(b"* OK synthetic FETCH endpoint\r\n")
        while line := self.rfile.readline(8192):
            tag, command, *rest = line.decode().strip().split()
            command = command.upper()
            if command == "LOGIN":
                self.wfile.write(f"{tag} OK login\r\n".encode())
            elif command == "CAPABILITY":
                self.wfile.write(f"* CAPABILITY IMAP4rev1\r\n{tag} OK capability\r\n".encode())
            elif command == "EXAMINE":
                self.wfile.write(
                    (
                        f"* {len(self.server.uids)} EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n"
                        f"* OK [UIDNEXT {self.server.uidnext}] next\r\n{tag} OK examine\r\n"
                    ).encode()
                )
            elif command == "UID" and rest[0].upper() == "SEARCH":
                selected = self.server.uids
                if rest[1].upper() == "UID":
                    first, last = map(int, rest[2].split(":"))
                    selected = [uid for uid in selected if first <= uid <= last]
                else:
                    assert rest[1].upper() == "ALL"
                self.server.trace.append({"search": selected[:]})
                self.wfile.write(
                    (
                        "* SEARCH"
                        + "".join(f" {uid}" for uid in selected)
                        + f"\r\n{tag} OK search\r\n"
                    ).encode()
                )
            elif command == "UID" and rest[0].upper() == "FETCH":
                requested = list(map(int, rest[1].split(",")))
                returned = requested[:]
                hit = self.server.fault is not None and self.server.target in requested
                if hit:
                    if self.server.fault in ["missing", "duplicate"]:
                        returned.remove(self.server.target)
                        if self.server.fault == "duplicate":
                            returned.append(returned[0])  # Same count, wrong UID coverage.
                    elif self.server.fault == "empty":
                        returned = []
                    elif self.server.fault == "unexpected":
                        returned.append(9999)
                    else:
                        raise AssertionError("unknown injected fault")
                self.server.trace.append(
                    {
                        "requested": requested,
                        "returned": returned[:],
                        "fault": self.server.fault if hit else None,
                    }
                )
                # Valid responses need not be in the request's order.
                for index, uid in enumerate(reversed(returned), 1):
                    header = (
                        f"From: sender@example.test\r\nSubject: Synthetic {uid}\r\n"
                        f"Message-ID: <{uid}@example.test>\r\n\r\n"
                    ).encode()
                    flags = "\\Seen" if uid == self.server.changed_uid else ""
                    self.wfile.write(
                        (
                            f"* {index} FETCH (UID {uid} FLAGS ({flags}) "
                            f'INTERNALDATE "14-Nov-2023 22:13:20 +0000" BODY[HEADER] {{{len(header)}}}\r\n'
                        ).encode()
                        + header
                        + b")\r\n"
                    )
                self.wfile.write(f"{tag} OK fetch\r\n".encode())
            elif command == "LOGOUT":
                self.wfile.write(f"* BYE closing\r\n{tag} OK logout\r\n".encode())
                return
            else:
                raise AssertionError("unexpected endpoint command")


def snapshot(database):
    with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
        db.execute("BEGIN")
        return {
            "entries": db.execute(
                "SELECT id,uid,flags,body,active FROM mailbox_entries ORDER BY uid"
            ).fetchall(),
            "mailbox": db.execute(
                "SELECT history_cursor_uid,scan_in_progress,sync_generation FROM mailboxes"
            ).fetchone(),
            "operations": db.execute("SELECT * FROM operation_outbox ORDER BY id").fetchall(),
            "events": db.execute("SELECT * FROM interaction_events ORDER BY sequence").fetchall(),
        }


def exercise(binary, folder, scenario, mode, result):
    historical = scenario == "history"
    tail = scenario == "tail"
    uids = [1001, 1002, 4000] if historical else list(range(1, 102)) if tail else [1, 2]
    deleted = 1003 if historical else 202 if tail else 3
    target = 1002 if historical else 101 if tail else 2
    fault = scenario if scenario in ["empty", "duplicate", "unexpected"] else "missing"
    database, config, fixture = folder / "mail.db", folder / "imap.json", folder / "fixture.json"
    fixture.write_text(
        json.dumps(
            {
                "account_id": "fetch-test",
                "mailbox": "INBOX",
                "uidvalidity": 7,
                "uidnext": max([*uids, deleted]) + 1,
                "complete": True,
                "entries": [
                    {
                        "uid": uid,
                        "internal_date": 1700000000,
                        "sender": "sender@example.test",
                        "subject": f"Synthetic {uid}",
                        "rfc_message_id": f"{uid}@example.test",
                        "flags": [],
                        "body": f"Cached {uid}",
                    }
                    for uid in sorted([*uids, deleted])
                ],
            }
        )
    )
    subprocess.run(
        [str(binary), "sync-fixture", str(database), str(fixture)],
        check=True,
        capture_output=True,
        timeout=10,
    )
    core = cli.Core(binary, database, None)
    try:
        entries, cursor = [], None
        while True:
            page = core.call("list_messages", {"limit": 100, "cursor": cursor})
            entries.extend(page["items"])
            cursor = page["next_cursor"]
            if cursor is None:
                break
        assert len(entries) == len(uids) + 1
        entry = next(row for row in entries if row["uid"] == target)
        core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
        core.call(
            "set_seen", {"entry_id": entry["id"], "command_id": "preserved-pending", "seen": True}
        )
    finally:
        core.close()
    env = {key: value for key, value in os.environ.items() if not key.startswith("HEED_")}
    env["HEED_IMAP_PASSWORD"] = "synthetic-only"
    env["HEED_IMAP_READ_TIMEOUT_SECONDS"] = "2"
    with Endpoint(("127.0.0.1", 0), Handler) as server:
        server.uids, server.uidnext = uids, max([*uids, deleted]) + 1
        server.target, server.fault, server.trace, server.changed_uid = target, None, [], None
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            config.write_text(
                json.dumps(
                    {
                        "account_id": "fetch-test",
                        "mailbox": "INBOX",
                        "host": "127.0.0.1",
                        "port": server.server_address[1],
                        "username": "synthetic",
                        "transport": "local_plaintext",
                    }
                )
            )
            command = [
                str(binary),
                "sync-imap" if mode == "scan" else "sync-incremental",
                str(database),
                str(config),
            ]
            if historical:
                # Advance normally from cursor1 to1001 before faulting this interval.
                warmup = subprocess.run(
                    command, env=env, capture_output=True, text=True, timeout=10
                )
                assert warmup.returncode == 0, warmup.stderr
                assert snapshot(database)["mailbox"][0] == 1001
            before = snapshot(database)
            server.fault, server.changed_uid = fault, min(uids)
            failed = subprocess.run(command, env=env, capture_output=True, text=True, timeout=10)
            after = snapshot(database)
            result.update(
                scenario=scenario,
                mode=mode,
                before=before,
                after_failure=after,
                failure_exit=failed.returncode,
                failure_stdout=failed.stdout,
                failure_stderr=failed.stderr,
            )
            assert failed.returncode != 0, "incomplete FETCH was accepted as a complete scan"
            assert failed.stderr.strip() == "heed-core: imap_sync_failed"
            assert [(row[0], row[1], row[3], row[4]) for row in after["entries"]] == [
                (row[0], row[1], row[3], row[4]) for row in before["entries"]
            ]
            changed = [row[1] for row in after["entries"] if json.loads(row[2])]
            assert changed == ([min(uids)] if tail else []), changed
            assert after["mailbox"][0] == before["mailbox"][0] and after["mailbox"][1] == 1
            assert (
                after["operations"] == before["operations"] and after["events"] == before["events"]
            )
            core = cli.Core(binary, database, None)
            try:
                assert core.call("get_message", {"id": entry["id"]})["body"] == f"Cached {target}"
                status = core.call(
                    "get_sync_status", {"account_id": "fetch-test", "mailbox": "INBOX"}
                )
                if mode == "scan":
                    assert status is None
                else:
                    assert status["phase"] == "error" and status["error_code"] == "imap_sync_failed"
                    assert status["next_attempt_at"] is None
            finally:
                core.close()
            assert snapshot(database) == after
            server.fault = None
            if scenario == "expunged":
                server.uids = [uid for uid in uids if uid != target]
            recovered = subprocess.run(command, env=env, capture_output=True, text=True, timeout=10)
            assert recovered.returncode == 0, recovered.stderr
            final = snapshot(database)
            result["after_recovery"] = final
            assert {row[1] for row in final["entries"] if row[4]} == set(server.uids)
            assert [(row[0], row[1], row[3]) for row in final["entries"]] == [
                (row[0], row[1], row[3]) for row in before["entries"]
            ]
            assert final["mailbox"][1] == 0
            assert final["mailbox"][0] == (2001 if historical else before["mailbox"][0])
            assert (
                final["operations"] == before["operations"] and final["events"] == before["events"]
            )
            result.update(
                after_recovery=final, recovery_report=json.loads(recovered.stdout), passed=True
            )
        finally:
            result["trace"] = server.trace
            server.shutdown()
            thread.join(timeout=5)
            assert not thread.is_alive()
            result["endpoint_stopped"] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument(
        "--case",
        choices=["missing", "empty", "duplicate", "unexpected", "tail", "history", "expunged"],
    )
    args = parser.parse_args()
    if not __debug__:
        parser.error("assertions must be enabled")
    binary = args.core.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    report = {"core_sha256": digest, "real_account": False, "passed": False, "cases": []}
    try:
        scenarios = (
            [args.case]
            if args.case
            else ["missing", "empty", "duplicate", "unexpected", "tail", "history", "expunged"]
        )
        for scenario in scenarios:
            for mode in ["incremental"] if scenario == "history" else ["scan", "incremental"]:
                row = {"passed": False}
                report["cases"].append(row)
                temp = None
                try:
                    with tempfile.TemporaryDirectory(prefix="heed-fetch-page-") as temp:
                        exercise(binary, Path(temp), scenario, mode, row)
                finally:
                    row["temporary_resources_cleaned"] = (
                        temp is not None and not Path(temp).exists()
                    )
        assert hashlib.sha256(binary.read_bytes()).hexdigest() == digest, (
            "core changed during replay"
        )
        report["passed"] = True
    finally:
        (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": True, "cases": len(report["cases"])}))


if __name__ == "__main__":
    main()
