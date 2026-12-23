#!/usr/bin/env python3
"""Supplement FETCH coverage with initial sync, MIME, range and worker evidence."""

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
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
pages = load_script("fetch_pages", ROOT / "scripts/test-fetch-completeness.py")
cli = pages.cli
MARKER = "SYNTHETIC_PRIVATE_MARKER"


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(5)
        self.wfile.write(f"* OK {MARKER}\r\n".encode())
        while line := self.rfile.readline(8192):
            tag, command, *rest = line.decode().strip().split()
            command = command.upper()
            if command == "LOGIN":
                self.wfile.write(f"{tag} OK {MARKER}\r\n".encode())
            elif command == "CAPABILITY":
                self.wfile.write(f"* CAPABILITY IMAP4rev1\r\n{tag} OK capability\r\n".encode())
            elif command == "SELECT":
                # Read-only test endpoint: do not let the independent Seen worker
                # complete queued writes while exercising header reconciliation.
                self.server.trace.append(
                    {"operation_select": "NO", "tag": tag, "time": time.monotonic()}
                )
                self.wfile.write(f"{tag} NO writes unavailable\r\n".encode())
            elif command == "EXAMINE":
                self.wfile.write(
                    (
                        f"* {len(self.server.uids)} EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n"
                        f"* OK [UIDNEXT {self.server.uidnext}] next\r\n{tag} OK examine\r\n"
                    ).encode()
                )
            elif command == "UID" and rest[0].upper() == "SEARCH":
                interval = list(map(int, rest[2].split(":"))) if rest[1].upper() == "UID" else None
                selected = [
                    u
                    for u in self.server.uids
                    if interval is None or interval[0] <= u <= interval[1]
                ]
                self.server.trace.append(
                    {"search": selected, "range": interval, "tag": tag, "time": time.monotonic()}
                )
                self.wfile.write(
                    (
                        "* SEARCH" + "".join(f" {u}" for u in selected) + f"\r\n{tag} OK search\r\n"
                    ).encode()
                )
            elif command == "UID" and rest[0].upper() == "FETCH":
                requested = list(map(int, rest[1].split(",")))
                if "RFC822.SIZE" in " ".join(rest).upper():
                    self.server.trace.append({"size_query": requested, "time": time.monotonic()})
                    for index, uid in enumerate(requested, 1):
                        raw = (
                            f"From: sender@example.test\r\nSubject: {MARKER} {uid}\r\n"
                            f"Message-ID: <{uid}@example.test>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n"
                            f"Cached MIME {uid} {MARKER}\r\n"
                        ).encode()
                        self.wfile.write(
                            f"* {index} FETCH (UID {uid} RFC822.SIZE {len(raw)})\r\n".encode()
                        )
                    self.wfile.write(f"{tag} OK size\r\n".encode())
                    continue
                body = "BODY.PEEK[]" in " ".join(rest).upper()
                fault = self.server.fault if not body and self.server.target in requested else None
                returned = requested[:]
                if fault == "missing":
                    returned.remove(self.server.target)
                elif fault == "empty":
                    returned = []
                self.server.trace.append(
                    {
                        "requested": requested,
                        "returned": returned[:],
                        "body": body,
                        "fault": fault,
                        "tag": tag,
                        "completion": f"{tag} OK {MARKER}",
                        "time": time.monotonic(),
                    }
                )
                for index, uid in enumerate(reversed(returned), 1):
                    header = (
                        f"From: sender@example.test\r\nSubject: {MARKER} {uid}\r\n"
                        f"Message-ID: <{uid}@example.test>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n"
                    ).encode()
                    if fault == "unparseable" and uid == self.server.target:
                        header = b""
                    if body:
                        header += f"Cached MIME {uid} {MARKER}\r\n".encode()
                    uid_field = (
                        "" if fault == "no_uid" and uid == self.server.target else f"UID {uid} "
                    )
                    flags = "\\Seen" if uid in self.server.changed else ""
                    prefix = f'* {index} FETCH ({uid_field}FLAGS ({flags}) INTERNALDATE "14-Nov-2023 22:13:20 +0000"'
                    if fault == "no_header" and uid == self.server.target:
                        self.wfile.write((prefix + ")\r\n").encode())
                    else:
                        self.wfile.write(
                            (
                                prefix + f" BODY[{'' if body else 'HEADER'}] {{{len(header)}}}\r\n"
                            ).encode()
                            + header
                            + b")\r\n"
                        )
                self.wfile.write(f"{tag} OK {MARKER}\r\n".encode())
            elif command == "LOGOUT":
                self.wfile.write(f"* BYE closing\r\n{tag} OK logout\r\n".encode())
                return
            else:
                self.server.errors.append(f"unsupported command {command}")
                self.wfile.write(f"{tag} BAD unsupported\r\n".encode())


@contextmanager
def endpoint(uids, uidnext, result):
    with pages.Endpoint(("127.0.0.1", 0), Handler) as server:
        server.uids, server.uidnext = list(uids), uidnext
        server.target, server.fault, server.changed = 2, None, set()
        server.trace, server.errors = [], []
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(timeout=6)
            result.update(
                trace=server.trace,
                endpoint_errors=server.errors,
                endpoint_stopped=not thread.is_alive(),
            )
            assert not thread.is_alive() and not server.errors


def environment():
    return {
        **{k: v for k, v in os.environ.items() if not k.startswith("HEED_")},
        "HEED_IMAP_PASSWORD": f"password-{MARKER}",
        "HEED_POLL_SECONDS": "3600",
        "HEED_IMAP_READ_TIMEOUT_SECONDS": "2",
    }


def configuration(folder, server):
    path = folder / "imap.json"
    path.write_text(
        json.dumps(
            {
                "account_id": "fetch-test",
                "mailbox": "INBOX",
                "host": "127.0.0.1",
                "port": server.server_address[1],
                "username": f"user-{MARKER}",
                "transport": "local_plaintext",
            }
        )
    )
    return path


def fixture(binary, db, uids, uidnext):
    path = db.parent / "fixture.json"
    path.write_text(
        json.dumps(
            {
                "account_id": "fetch-test",
                "mailbox": "INBOX",
                "uidvalidity": 7,
                "uidnext": uidnext,
                "complete": True,
                "entries": [
                    {
                        "uid": u,
                        "internal_date": 1700000000,
                        "sender": "sender@example.test",
                        "subject": f"Original {u}",
                        "flags": [],
                        "body": f"Cached {u}",
                    }
                    for u in uids
                ],
            }
        )
    )
    subprocess.run(
        [str(binary), "sync-fixture", str(db), str(path)],
        capture_output=True,
        check=True,
        timeout=10,
    )


def snapshot(db):
    with sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True) as connection:
        connection.execute("BEGIN")
        facts = connection.execute("SELECT * FROM mailbox_entries ORDER BY uid")
        columns = [column[0] for column in facts.description]
        full_entries = [dict(zip(columns, row)) for row in facts]
        return {
            "entries": connection.execute(
                "SELECT id,uid,flags,body,active,subject FROM mailbox_entries ORDER BY uid"
            ).fetchall(),
            "entry_facts": full_entries,
            "mailbox": connection.execute(
                "SELECT history_cursor_uid,scan_in_progress,sync_generation FROM mailboxes"
            ).fetchone(),
            "operations": connection.execute(
                "SELECT * FROM operation_outbox ORDER BY id"
            ).fetchall(),
            "events": connection.execute(
                "SELECT * FROM interaction_events ORDER BY sequence"
            ).fetchall(),
            "mime": [
                (i, raw.hex(), hashlib.sha256(raw).hexdigest(), fetched)
                for i, raw, fetched in connection.execute(
                    "SELECT entry_id,raw_mime,fetched_at FROM message_content ORDER BY entry_id"
                )
            ],
            "changes": connection.execute("SELECT * FROM change_log ORDER BY sequence").fetchall(),
        }


def entries(state):
    return {row[1]: row for row in state["entries"]}


def listing(core):
    rows, cursor = [], None
    while True:
        page = core.call("list_messages", {"limit": 100, "cursor": cursor})
        rows.extend(page["items"])
        cursor = page["next_cursor"]
        if cursor is None:
            assert len({r["id"] for r in rows}) == len(rows)
            return rows


def run(binary, db, config, mode, result, label, success=True):
    command = [
        str(binary),
        "sync-imap" if mode == "scan" else "sync-incremental",
        str(db),
        str(config),
    ]
    completed = subprocess.run(
        command, env=environment(), capture_output=True, text=True, timeout=12
    )
    result[label] = {
        "command": command,
        "exit": completed.returncode,
        "stdout": completed.stdout,
        "stderr": completed.stderr,
    }
    if success:
        assert completed.returncode == 0, result[label]
        return json.loads(completed.stdout)
    assert completed.returncode != 0 and completed.stdout == "", result[label]
    assert completed.stderr.strip() == "heed-core: imap_sync_failed", result[label]
    assert MARKER not in completed.stderr


def offline(binary, db, state, result, label):
    core = cli.Core(binary, db, None)
    try:
        rows = listing(core)
        assert {r["id"] for r in rows} == {r[0] for r in state["entries"] if r[4]}
        reads = [
            core.call("get_message", {"id": row[0]})
            for row in state["entries"]
            if row[4] and row[3]
        ]
        assert all(r["body"] == entries(state)[r["uid"]][3] for r in reads)
        result[label] = {
            "rows": rows,
            "reads": reads,
            "search": core.call("search", {"query": "Cached", "limit": 100}),
        }
        assert result[label]["search"]
    finally:
        core.close()
    assert snapshot(db) == state


def protocol(binary, folder, result, fault, mode, initial=False):
    db = folder / "mail.db"
    if not initial:
        fixture(binary, db, [1, 2, 3], 4)
    with endpoint([1, 2], 4, result) as server:
        config = configuration(folder, server)
        server.fault = fault
        run(binary, db, config, mode, result, "failure", False)
        failed = snapshot(db)
        assert set(entries(failed)) == (set() if initial else {1, 2, 3})
        assert all(row[4] for row in failed["entries"])
        assert any(t.get("fault") == fault for t in server.trace)
        assert any(
            "search" in t and (t["range"] is None) == (initial or mode == "scan")
            for t in server.trace
        )
        result["failed"] = failed
        server.fault = None
        run(binary, db, config, mode, result, "recovery")
        recovered = snapshot(db)
        assert {r[1] for r in recovered["entries"] if r[4]} == {1, 2}
        run(binary, db, config, mode, result, "stable")
        assert snapshot(db)["entries"] == recovered["entries"]
        server.uids = []
        trace_start = len(server.trace)
        run(binary, db, config, mode, result, "empty_search")
        assert not any(r[4] for r in snapshot(db)["entries"])
        assert not any("requested" in t for t in server.trace[trace_start:])
        result["recovered"] = recovered


def tail(binary, folder, result, mode):
    db = folder / "mail.db"
    fixture(binary, db, [u for u in range(1, 105) if u not in (50, 103)] + [202], 203)
    before = snapshot(db)
    with endpoint(range(1, 105), 203, result) as server:
        config = configuration(folder, server)
        server.target, server.fault, server.changed = 102, "missing", {1, 101}
        run(binary, db, config, mode, result, "failure", False)
        failed = snapshot(db)
        rows = entries(failed)
        assert 50 in rows and 103 not in rows and json.loads(rows[1][2]) == ["\\Seen"]
        for uid in (101, 102, 104, 202):
            assert rows[uid] == entries(before)[uid]
            assert next(r for r in failed["entry_facts"] if r["uid"] == uid) == next(
                r for r in before["entry_facts"] if r["uid"] == uid
            )
        # The failed page produces no insert/update entry change, including new UID103.
        changed_ids = {row[0] for uid, row in rows.items() if uid <= 100}
        extra_changes = failed["changes"][len(before["changes"]) :]
        assert all(row[2] in changed_ids for row in extra_changes if row[1].startswith("entry_"))
        offline(binary, db, failed, result, "offline_failure")
        server.fault = None
        run(binary, db, config, mode, result, "recovery")
        recovered = snapshot(db)
        assert {r[1] for r in recovered["entries"] if r[4]} == set(range(1, 105))
        assert json.loads(entries(recovered)[101][2]) == ["\\Seen"]
        assert all(entries(recovered)[u][0] == r[0] for u, r in rows.items())
        run(binary, db, config, mode, result, "stable")
        assert snapshot(db)["entries"] == recovered["entries"]
        result.update(before=before, failed=failed, recovered=recovered)


def history(binary, folder, result):
    db = folder / "mail.db"
    uids = [1, 1001, 1002, 1003, 2001, 2002, 4000, 4001]
    fixture(binary, db, uids, 4002)
    with endpoint(uids, 4002, result) as server:
        config = configuration(folder, server)
        run(binary, db, config, "incremental", result, "warmup")
        before = snapshot(db)
        assert before["mailbox"][0] == 1001
        server.uids = [u for u in uids if u not in (1003, 2002, 4001)]
        server.changed, server.target, server.fault = {1001, 2001, 4000}, 1002, "missing"
        run(binary, db, config, "incremental", result, "failure", False)
        failed = snapshot(db)
        assert failed["mailbox"][0] == 1001 and failed["mailbox"][1] == 1
        assert not entries(failed)[4001][4] and json.loads(entries(failed)[4000][2]) == ["\\Seen"]
        for uid in (1, 1001, 1002, 1003, 2001, 2002):
            assert entries(failed)[uid] == entries(before)[uid]
        offline(binary, db, failed, result, "offline_failure")
        server.fault = None
        run(binary, db, config, "incremental", result, "recovery")
        recovered = snapshot(db)
        assert recovered["mailbox"][0] == 2001 and recovered["mailbox"][2] > failed["mailbox"][2]
        assert not entries(recovered)[1003][4] and json.loads(entries(recovered)[1001][2]) == [
            "\\Seen"
        ]
        assert entries(recovered)[2002][4] and entries(recovered)[2001] == entries(before)[2001]
        run(binary, db, config, "incremental", result, "later_interval")
        later = snapshot(db)
        assert not entries(later)[2002][4] and json.loads(entries(later)[2001][2]) == ["\\Seen"]
        for i in range(4):
            run(binary, db, config, "incremental", result, f"stable_rotation_{i}")
        final = snapshot(db)
        assert final["entries"] == later["entries"]
        assert [(r[0], r[1], r[3]) for r in final["entries"]] == [
            (r[0], r[1], r[3]) for r in before["entries"]
        ]
        result.update(before=before, failed=failed, recovered=recovered, later=later, final=final)


def status(core):
    return core.call("get_sync_status", {"account_id": "fetch-test", "mailbox": "INBOX"})


def wait_status(core, predicate, timeout=35):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = status(core)
        if last and predicate(last):
            return last
        time.sleep(0.1)
    raise AssertionError(f"status timeout: {last}")


def cache(binary, db, config):
    with patch.dict(os.environ, environment(), clear=True):
        core = cli.Core(binary, db, config)
    try:
        wait_status(core, lambda s: s["phase"] == "idle")
        rows = listing(core)
        for row in rows:
            if row["uid"] in (1, 2):
                assert core.call("fetch_body", {"id": row["id"]})["cached"]
    finally:
        core.close()
    return rows


def mime(binary, folder, result, expunged=False):
    db = folder / "mail.db"
    with endpoint([1, 2, 3], 4, result) as server:
        config = configuration(folder, server)
        rows = cache(binary, db, config)
        core = cli.Core(binary, db, None)
        try:
            target = next(r["id"] for r in rows if r["uid"] == 2)
            for kind in ("opened", "priority_up"):
                core.call("record_interaction", {"entry_id": target, "kind": kind})
            core.call("set_seen", {"entry_id": target, "command_id": "keep-pending", "seen": True})
        finally:
            core.close()
        before = snapshot(db)
        assert (
            len(before["mime"]) == 2
            and len(before["events"]) == 2
            and len(before["operations"]) == 1
        )
        server.uids, server.fault, server.changed = [1, 2], "missing", {1}
        run(binary, db, config, "incremental", result, "failure", False)
        failed = snapshot(db)
        for key in ("entries", "mime", "operations", "events"):
            assert failed[key] == before[key], key
        offline(binary, db, failed, result, "offline_failure")
        server.fault = None
        if expunged:
            server.uids = [1]
        run(binary, db, config, "incremental", result, "recovery")
        recovered = snapshot(db)
        assert {r[1] for r in recovered["entries"] if r[4]} == set(server.uids)
        assert [(r[0], r[1], r[3]) for r in recovered["entries"]] == [
            (r[0], r[1], r[3]) for r in before["entries"]
        ]
        for key in ("mime", "operations", "events"):
            assert recovered[key] == before[key], key
        offline(binary, db, recovered, result, "offline_recovery")
        run(binary, db, config, "incremental", result, "stable")
        assert snapshot(db)["entries"] == recovered["entries"]
        result.update(before=before, failed=failed, recovered=recovered)


def worker(binary, folder, result):
    db = folder / "mail.db"
    with endpoint([1, 2, 3], 4, result) as server:
        config = configuration(folder, server)
        cached_rows = cache(binary, db, config)
        seed = cli.Core(binary, db, None)
        try:
            target = next(r["id"] for r in cached_rows if r["uid"] == 2)
            for kind in ("opened", "priority_up"):
                seed.call("record_interaction", {"entry_id": target, "kind": kind})
            seed.call(
                "set_seen",
                {"entry_id": target, "command_id": "worker-preserved-pending", "seen": True},
            )
        finally:
            seed.close()
        before = snapshot(db)
        server.uids, server.fault = [1, 2], "missing"
        with patch.dict(os.environ, environment(), clear=True):
            core = cli.Core(binary, db, config)
        try:
            first = wait_status(core, lambda s: s["phase"] == "error")
            assert first["error_code"] == "imap_sync_failed"
            result["first"] = first
            assert first["last_success_at"] is not None and first["last_report"] is not None
            assert first["next_attempt_at"] - first["last_error_at"] == 10
            second = wait_status(
                core,
                lambda s: s["phase"] == "error" and s["last_started_at"] > first["last_started_at"],
            )
            result["second"] = second
            assert second["next_attempt_at"] - second["last_error_at"] == 20
            assert second["last_success_at"] == first["last_success_at"]
            assert second["last_report"] == first["last_report"]
            failed = snapshot(db)  # Worker is sleeping for 20s; one read transaction.
            for key in ("entries", "mime", "operations", "events"):
                assert failed[key] == before[key], key
            assert len([t for t in server.trace if t.get("fault")]) == 2
            assert len([t for t in server.trace if t.get("operation_select") == "NO"]) == 2
            assert {r["uid"] for r in listing(core)} == {1, 2, 3}
            assert core.call("get_message", {"id": target})["body"] == entries(before)[2][3]
            assert {r["uid"] for r in core.call("search", {"query": "Cached"})} == {1, 2}
            backup = Path(core.call("backup_database")["backup"])
            offline(binary, backup, snapshot(backup), result, "offline_failed_backup")
            server.fault = None
            # No sync_now call: observe the original worker's scheduled retry.
            recovered_status = wait_status(
                core,
                lambda s: s["phase"] == "idle" and s["last_started_at"] > second["last_started_at"],
            )
            assert recovered_status["error_code"] is None
            assert recovered_status["last_success_at"] > first["last_success_at"]
            recovered = snapshot(db)
            assert {r[1] for r in recovered["entries"] if r[4]} == {1, 2}
            for key in ("mime", "operations", "events"):
                assert recovered[key] == before[key]
            result.update(
                first=first,
                second=second,
                recovered_status=recovered_status,
                before=before,
                failed=failed,
                recovered=recovered,
                same_pid=core.process.pid,
            )
        finally:
            core.process.stdin.close()
            try:
                core.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                core.process.kill()
                core.process.wait(timeout=5)
            result["stderr"] = core.process.stderr.read().decode()
            core.close()
            result["process_stopped"] = core.process.poll() is not None
        assert MARKER not in json.dumps([result["first"], result["second"], result["stderr"]])
        offline(binary, db, snapshot(db), result, "offline_recovery")
        run(binary, db, config, "incremental", result, "stable")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    if not __debug__:
        parser.error("assertions must be enabled")
    binary = args.core.resolve(strict=True)
    args.artifacts.mkdir(parents=True, exist_ok=False)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    report = {
        "core_sha256": digest,
        "script_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "real_account": False,
        "passed": False,
        "cases": [],
    }
    cases = [
        (f"{mode}-{fault}", protocol, (fault, mode))
        for mode in ("scan", "incremental")
        for fault in ("no_uid", "no_header", "unparseable")
    ]
    cases += [
        (f"initial-{fault}", protocol, (fault, "incremental", True))
        for fault in ("missing", "empty")
    ]
    cases += [(f"new-tail-{mode}", tail, (mode,)) for mode in ("scan", "incremental")]
    cases += [
        ("history-boundaries", history, ()),
        ("mime-retained", mime, ()),
        ("mime-expunged", mime, (True,)),
        ("automatic-worker", worker, ()),
    ]
    try:
        for name, function, extra in cases:
            row = {"name": name, "passed": False}
            report["cases"].append(row)
            temporary = None
            try:
                with tempfile.TemporaryDirectory(prefix="heed-fetch-boundary-") as temporary:
                    function(binary, Path(temporary), row, *extra)
            finally:
                row["core_unchanged"] = hashlib.sha256(binary.read_bytes()).hexdigest() == digest
                row["temporary_resources_cleaned"] = (
                    temporary is not None and not Path(temporary).exists()
                )
                assert row["core_unchanged"]
            assert row["temporary_resources_cleaned"]
            row["passed"] = True
            print(name, "passed", flush=True)
        report["passed"] = True
    finally:
        (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
