#!/usr/bin/env python3
"""Measure release core with a disposable synthetic Dovecot mailbox (Linux).

Requires the existing loopback test server on port 3144. Never starts/stops it.
Timings include RPC framing and observation delay; no performance SLA is implied.
"""

import argparse
import hashlib
import imaplib
import json
import math
import os
import platform
import re
import shutil
import signal
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from contextlib import closing
from datetime import UTC, datetime
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("heed_cli", ROOT / "scripts/heed-cli.py")
PASSWORD = "heed-test-password"
ACCOUNT = "scale-test"


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def distribution(values):
    ordered = sorted(values)
    return {
        "samples": len(ordered),
        "min_ms": ordered[0],
        "median_ms": statistics.median(ordered),
        "p95_ms": ordered[math.ceil(len(ordered) * 0.95) - 1],
        "max_ms": ordered[-1],
    }


def atomic_json(path, value):
    temporary = path.with_suffix(path.suffix + ".tmp")
    with temporary.open("x") as output:
        json.dump(value, output, indent=2)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    os.replace(temporary, path)


class Artifacts:
    def __init__(self, path):
        path.mkdir(parents=True, exist_ok=False)
        self.path, self.started, self.phase = path, time.monotonic(), "setup"
        self.lock = threading.Lock()

    def record(self, stream, **value):
        value = {"elapsed_seconds": time.monotonic() - self.started, "phase": self.phase, **value}
        with self.lock, (self.path / (stream + ".jsonl")).open("a") as output:
            output.write(json.dumps(value) + "\n")

    def stage(self, name):
        self.phase = name
        self.record("stages", event="start")
        print(name, file=sys.stderr, flush=True)


def sizes(path):
    result = {}
    for suffix in ("", "-wal", "-shm"):
        try:
            result[suffix or "db"] = Path(str(path) + suffix).stat().st_size
        except FileNotFoundError:
            result[suffix or "db"] = 0
    result["total"] = sum(result.values())
    return result


class Memory:
    def __init__(self, pid, database, artifacts, fail=False):
        self.pid, self.database, self.artifacts, self.fail = pid, database, artifacts, fail
        self.peaks, self.samples, self.hwm_kib, self.error = {}, 0, 0, None
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    def run(self):
        try:
            while not self.stop.is_set():
                if self.fail:
                    raise RuntimeError("injected monitor failure")
                try:
                    status = Path(f"/proc/{self.pid}/status").read_text()
                except FileNotFoundError:
                    return
                values = {
                    line.split()[0].rstrip(":"): int(line.split()[1])
                    for line in status.splitlines()
                    if line.startswith(("VmRSS:", "VmHWM:"))
                }
                rss, hwm = values.get("VmRSS", 0), values.get("VmHWM", 0)
                phase = self.artifacts.phase
                self.peaks[phase] = max(self.peaks.get(phase, 0), rss)
                self.hwm_kib = max(self.hwm_kib, hwm)
                self.artifacts.record("memory", pid=self.pid, rss_kib=rss, hwm_kib=hwm)
                if self.samples % 10 == 0:
                    self.artifacts.record("storage", pid=self.pid, bytes=sizes(self.database))
                self.samples += 1
                self.stop.wait(0.05)
        except BaseException as error:
            self.error = error

    def finish(self):
        self.stop.set()
        self.thread.join(timeout=2)
        assert not self.thread.is_alive(), "monitor failed to stop"
        if self.error:
            raise self.error
        assert self.hwm_kib > 0, "core RSS was not observed"
        return {
            "pid": self.pid,
            "sample_interval_seconds": 0.05,
            "samples": self.samples,
            "peak_rss_kib_by_phase": self.peaks,
            "process_hwm_kib": self.hwm_kib,
        }


def db_state(path):
    """One short read transaction: status/report/events/generation share a snapshot."""
    started = time.monotonic()
    with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True, timeout=5)) as connection:
        connection.execute("BEGIN")
        row = connection.execute("SELECT phase,last_report_json FROM sync_status").fetchone()
        events, sequence = connection.execute(
            "SELECT count(*),coalesce(max(sequence),0) FROM change_log "
            "WHERE kind='sync_status_updated' AND entity_id=?",
            (ACCOUNT,),
        ).fetchone()
        mailbox = connection.execute(
            "SELECT sync_generation,history_cursor_uid,scan_in_progress,"
            "uidvalidity,uidnext FROM mailboxes"
        ).fetchone()
        active, cached = connection.execute(
            "SELECT count(*),count(body) FROM mailbox_entries WHERE active=1"
        ).fetchone()
        return {
            "phase": row[0] if row else None,
            "report": json.loads(row[1]) if row and row[1] else None,
            "status_events": events,
            "status_sequence": sequence,
            "active": active,
            "cached": cached,
            "generation": mailbox[0] if mailbox else 0,
            "history_cursor_uid": mailbox[1] if mailbox else 1,
            "scan_in_progress": bool(mailbox and mailbox[2]),
            "uidvalidity": mailbox[3] if mailbox else None,
            "uidnext": mailbox[4] if mailbox else None,
            "observation_ms": (time.monotonic() - started) * 1000,
        }


def completed(before, after):
    """begin/finish each append an event atomically with status; generation alone cannot prove completion."""
    return (
        after["status_events"] == before["status_events"] + 2
        and after["status_sequence"] > before["status_sequence"]
        and after["phase"] == "idle"
        and not after["scan_in_progress"]
        and after["generation"] > before["generation"]
        and after["report"] is not None
    )


def message(index):
    return (
        f"From: sender{index % 100:03d}@example.test\r\nTo: heed@localhost\r\n"
        f"Message-ID: <scale-{index:08d}@example.test>\r\n"
        f"Subject: Scale item{index:08d} topic{index % 100:03d}\r\n"
        "Content-Type: text/plain; charset=utf-8\r\n\r\n"
        f"Synthetic body bodytoken{index:08d}.\r\n"
    ).encode()


def remote():
    client = imaplib.IMAP4("127.0.0.1", 3144, timeout=30)
    try:
        client.login("heed", PASSWORD)
        return client
    except BaseException:
        client.shutdown()
        raise


def server_state(client, mailbox):
    kind, count = client.select(mailbox, readonly=True)
    assert kind == "OK"
    validity = int(client.response("UIDVALIDITY")[1][0])
    next_uid = int(client.response("UIDNEXT")[1][0])
    kind, data = client.uid("SEARCH", None, "ALL")
    assert kind == "OK"
    uids = [int(value) for value in data[0].split()]
    assert len(set(uids)) == len(uids) == int(count[0])
    return {"uidvalidity": validity, "uidnext": next_uid, "count": len(uids), "uids": uids}


def append(client, mailbox, index):
    raw = message(index)
    kind, reply = client.append(
        mailbox, None, imaplib.Time2Internaldate(1700000000 + index // 10), raw
    )
    assert kind == "OK", "APPEND failed; not retried"
    receipt = re.search(rb"\[APPENDUID (\d+) (\d+)\]", b" ".join(reply))
    assert receipt, "Dovecot APPEND omitted UIDPLUS receipt; not retried"
    return int(receipt[1]), int(receipt[2]), len(raw)


def append_batch(client, mailbox, indices):
    """MULTIAPPEND + LITERAL+, only for our short deterministic ASCII fixtures.

    imaplib has no public MULTIAPPEND method. Its command helper still owns the
    tag and tagged-response parsing; this argument contains complete literals.
    UIDPLUS lists returned UIDs in the order of the appended messages.
    """
    payload, byte_count = mailbox.encode("ascii"), 0
    for index in indices:
        raw = message(index)
        payload += (
            b" "
            + imaplib.Time2Internaldate(1700000000 + index // 10).encode("ascii")
            + b" {"
            + str(len(raw)).encode("ascii")
            + b"+}\r\n"
            + raw
        )
        byte_count += len(raw)
    kind, reply = client._simple_command("APPEND", payload)
    assert kind == "OK", "MULTIAPPEND failed; not retried"
    validity, uids = append_uids(reply, len(indices))
    return validity, uids, byte_count


def append_uids(reply, expected):
    receipt = re.search(rb"\[APPENDUID (\d+) ([\d:,]+)\]", b" ".join(reply))
    assert receipt, "missing APPENDUID; not retried"
    uids = []
    for interval in receipt[2].split(b","):
        edges = list(map(int, interval.split(b":")))
        assert 1 <= len(edges) <= 2
        first, last = edges[0], edges[-1]
        assert 1 <= first <= last <= 2**32 - 1
        assert len(uids) + last - first + 1 <= expected, "oversized APPENDUID set"
        uids.extend(range(first, last + 1))
    assert len(uids) == len(set(uids)) == expected, "APPENDUID count/duplicate mismatch"
    return int(receipt[1]), uids


def command_output(command):
    try:
        return subprocess.check_output(
            command, text=True, stderr=subprocess.DEVNULL, timeout=5
        ).strip()
    except OSError, subprocess.SubprocessError:
        return "unknown (command unavailable/failed)"


class Run:
    def __init__(self, args):
        self.args = args
        self.art = Artifacts(args.artifacts.resolve())
        self.core = self.monitor = self.profile = None
        self.mailbox, self.created = "HeedScale-" + uuid.uuid4().hex, False
        self.creation_state, self.unknown_mailbox_exists = "not_attempted", None
        self.pids = []
        self.manifest()
        self.report = {
            "format_version": 2,
            "real_account": False,
            "messages": args.messages,
            "command": [sys.executable, *sys.argv],
            "source_head": command_output(["git", "rev-parse", "HEAD"]),
            "source_status": command_output(["git", "status", "--short"]),
            "core_path": str(args.core),
            "core_sha256": hashlib.sha256(args.core.read_bytes()).hexdigest(),
            "tool_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "started_at_utc": datetime.now(UTC).isoformat(),
            "limits_seconds": {
                "rpc": 30,
                "imap_inactivity": 30,
                "sqlite_busy": 5,
                "phase": args.deadline_seconds,
                "whole_run": args.overall_seconds,
            },
            "poll_seconds": 3600,
            "observations_seconds": {
                "initial": 0.5,
                "incremental": 0.05,
                "rss": 0.05,
                "storage": 0.5,
            },
            "environment": {
                "os": platform.system(),
                "kernel": platform.release(),
                "machine": platform.machine(),
                "logical_cpus": os.cpu_count(),
                "cpu": command_output(["lscpu", "-J"]),
                "memory": [
                    line
                    for line in Path("/proc/meminfo").read_text().splitlines()
                    if line.startswith(("MemTotal:", "MemAvailable:"))
                ],
                "python": platform.python_version(),
                "dovecot_version": command_output(["dovecot", "--version"]),
                "server_filesystem": command_output(
                    ["findmnt", "-n", "-o", "FSTYPE", "-T", str(ROOT / ".cache/dovecot/Maildir")]
                ),
                "load_average_at_start": os.getloadavg(),
            },
            "corpus": {
                "generator_version": 1,
                "seed": "deterministic index 1..N",
                "internaldate": "1700000000 + index // 10 (Unix seconds)",
                "senders": 100,
                "topics": 100,
                "rfc822_bytes_each": len(message(1)),
                "body_bytes_each": len(b"Synthetic body bodytoken00000001.\r\n"),
            },
            "timing_scope": "monotonic wall time, includes RPC framing/observers; OS/server caches not flushed",
        }

    def manifest(self):
        atomic_json(
            self.art.path / "resources.json",
            {
                "host": "127.0.0.1",
                "port": 3144,
                "mailbox": self.mailbox,
                "created": self.created,
                "creation_state": self.creation_state,
                "unknown_mailbox_exists": self.unknown_mailbox_exists,
                "profile": str(self.profile) if self.profile else None,
                "core_pids": self.pids,
                "recovery": "Only remove this exact mailbox if created=true and this exact private profile after verifying no owned core is running. Unknown/intent CREATE requires ownership review even if created=false; existence alone does not prove ownership. Never bulk-delete Heed* or stop the server. SIGKILL/host loss cannot run finally.",
            },
        )

    def call(self, method, params=None):
        started = time.monotonic()
        try:
            result = self.core.call(method, params)
        except BaseException as error:
            self.art.record(
                "rpc",
                method=method,
                ms=(time.monotonic() - started) * 1000,
                ok=False,
                error_type=type(error).__name__,
            )
            raise
        ms = (time.monotonic() - started) * 1000
        self.art.record("rpc", method=method, ms=ms, ok=True)
        return result, ms

    def snapshot(self):
        state = db_state(self.database)
        self.art.record("progress", state=state)
        return state

    def start_core(self, online):
        started = time.monotonic()
        # Own the object before __init__ performs its first blocking hello. The
        # shared CLI constructor catches Exception, but cancellation is broader.
        self.core = cli.Core.__new__(cli.Core)
        try:
            cli.Core.__init__(
                self.core, self.args.core, self.database, self.config if online else None
            )
        finally:
            if hasattr(self.core, "process"):
                self.pids.append(self.core.process.pid)
            else:
                self.core = None  # Popen failed; there is no child to reclaim.
            self.manifest()
        self.monitor = Memory(
            self.core.process.pid, self.database, self.art, self.args.fault == "monitor"
        )
        hello, _ = self.call("hello")
        return {"spawn_and_hello_seconds": time.monotonic() - started, "hello": hello}

    def stop_core(self):
        errors = []
        if self.monitor:
            monitor, self.monitor = self.monitor, None
            try:
                self.report.setdefault("memory", []).append(monitor.finish())
            except BaseException as error:
                errors.append(error)
        if self.core:
            core, self.core = self.core, None
            try:
                # Ordinary constructor errors may already have closed it.
                if core.process.poll() is None or not core.process.stderr.closed:
                    core.close()
            except BaseException as error:
                errors.append(error)
        if errors:
            raise RuntimeError("; ".join(str(error) for error in errors))

    def wait_sync(self, before, started, initial=False):
        deadline = started + self.args.deadline_seconds
        intermediate = None
        last_count = 0
        while time.monotonic() < deadline:
            state = self.snapshot()
            assert state["phase"] != "error", "sync entered error"
            assert state["status_events"] <= before["status_events"] + 2, (
                "unexpected extra sync attempt"
            )
            if initial:
                assert state["active"] >= last_count
                last_count = state["active"]
                if (
                    intermediate is None
                    and 0 < state["active"] < self.args.messages
                    and state["phase"] == "running"
                ):
                    page, ms = self.call("list_messages", {"limit": 1})
                    assert page["items"]
                    intermediate = {"observed_committed": state["active"], "rpc_ms": ms}
            if completed(before, state):
                status, _ = self.call(
                    "get_sync_status", {"account_id": ACCOUNT, "mailbox": self.mailbox}
                )
                assert status["phase"] == "idle" and status["last_report"] == state["report"]
                result = {"seconds": time.monotonic() - started, "state": state}
                if initial:
                    result["list_during_sync"] = intermediate
                return result
            time.sleep(0.5 if initial else 0.05)
        raise TimeoutError("sync phase deadline")

    def sync(self, upper):
        before = self.snapshot()
        recent = max(1, upper - 999)
        first = before["history_cursor_uid"] if before["history_cursor_uid"] < recent else 1
        end = min(first + 999, recent - 1)
        started = time.monotonic()
        self.call("sync_now")
        result = self.wait_sync(before, started)
        result["ranges_from_algorithm"] = {"recent": [recent, upper], "history": [first, end]}
        assert result["state"]["history_cursor_uid"] == (1 if end == recent - 1 else end + 1)
        self.art.record("rounds", **result)
        return result

    def pages(self, expected_uids, previous=None, headers_only=False):
        latencies, identities, entries, cursor, order, tied_boundaries = [], {}, [], None, None, 0
        started = time.monotonic()
        while True:
            assert time.monotonic() - started < self.args.deadline_seconds, "pagination deadline"
            page, ms = self.call("list_messages", {"limit": 100, "cursor": cursor})
            latencies.append(ms)
            assert len(page["items"]) <= 100
            if order and page["items"] and order[0] == page["items"][0]["internal_date"]:
                tied_boundaries += 1
            for entry in page["items"]:
                key = (entry["internal_date"], entry["id"])
                assert order is None or order > key, "pagination order/duplicate"
                assert entry["uid"] not in identities
                index = expected_uids[entry["uid"]]
                assert entry["subject"] == f"Scale item{index:08d} topic{index % 100:03d}"
                assert entry["sender"] == f"sender{index % 100:03d}@example.test"
                assert entry["internal_date"] == 1700000000 + index // 10
                if headers_only:
                    assert not entry["body_cached"]
                if previous and entry["uid"] in previous:
                    assert previous[entry["uid"]] == entry["id"]
                identities[entry["uid"]] = entry["id"]
                entries.append(entry)
                order = key
            self.art.record("pages", page=len(latencies), rows=len(page["items"]), ms=ms)
            cursor = page["next_cursor"]
            if cursor is None:
                break
            assert page["items"], "empty nonterminal page"
        assert set(identities) == set(expected_uids)
        assert len(set(identities.values())) == len(identities)
        return (
            identities,
            entries,
            {
                "total_seconds": time.monotonic() - started,
                "rows": len(identities),
                "identity_sha256": digest(identities),
                "tied_page_boundaries": tied_boundaries,
                "latency": distribution(latencies),
                "first_ms": latencies[0],
                "last_ms": latencies[-1],
                "first_10": distribution(latencies[:10]),
                "last_10": distribution(latencies[-10:]),
            },
        )

    def search(self, label, term, expected):
        times = []
        for number in range(21):
            found, ms = self.call("search", {"query": term, "limit": 100})
            assert [entry["id"] for entry in found] == expected
            times.append(ms)
            self.art.record("searches", label=label, sample=number, ms=ms, returned=len(found))
        return {
            "returned_rows": len(expected),
            "first_ms": times[0],
            "subsequent": distribution(times[1:]),
        }

    def execute(self):
        self.art.stage("prepare")
        with remote() as client:
            self.creation_state = "intent"
            self.manifest()
            try:
                kind, _ = client.create(self.mailbox)
            except BaseException:
                self.creation_state = "unknown"
                self.manifest()
                raise
            if kind != "OK":
                self.creation_state = "rejected"
                self.manifest()
                raise RuntimeError("CREATE explicitly rejected; no ownership acquired")
            self.created = True
            self.creation_state = "confirmed"
            self.manifest()
            kind, data = client.capability()
            assert kind == "OK"
            self.report["capabilities_after_login"] = sorted(data[0].decode("ascii").split())
            assert {"UIDPLUS", "MULTIAPPEND", "LITERAL+"} <= set(
                self.report["capabilities_after_login"]
            )
            started, byte_count, uid_indices, epoch = time.monotonic(), 0, {}, None
            count_to_prepare = 1 if self.args.fault else self.args.messages
            for first in range(1, count_to_prepare + 1, self.args.batch_size):
                assert time.monotonic() - started < self.args.deadline_seconds, (
                    "preparation deadline"
                )
                indices = list(
                    range(first, min(first + self.args.batch_size, count_to_prepare + 1))
                )
                validity, uids, count = append_batch(client, self.mailbox, indices)
                assert epoch is None or validity == epoch
                for uid, index in zip(uids, indices):
                    assert uid not in uid_indices
                    uid_indices[uid] = index
                epoch = validity
                byte_count += count
                index = indices[-1]
                if index % 5000 == 0:
                    self.art.record("preparation", appended=index, bytes=byte_count)
                    print(f"prepared {index}/{self.args.messages}", file=sys.stderr, flush=True)
            server = server_state(client, self.mailbox)
            assert server["uidvalidity"] == epoch and set(server["uids"]) == set(uid_indices)
            assert server["uidnext"] > max(uid_indices)
            atomic_json(self.art.path / "server-baseline.json", server)
            self.report["preparation"] = {
                "seconds": time.monotonic() - started,
                "rfc822_bytes": byte_count,
                "uidvalidity": epoch,
                "uidnext": server["uidnext"],
                "count": server["count"],
                "method": "MULTIAPPEND with LITERAL+",
                "batch_size": self.args.batch_size,
            }
        if self.args.fault == "prepare":
            raise RuntimeError("injected preparation interruption")
        cache = ROOT / ".cache"
        cache.mkdir(exist_ok=True)
        self.profile = Path(tempfile.mkdtemp(prefix="heed-scale-", dir=cache)).resolve()
        self.database, self.config = self.profile / "heed.db", self.profile / "imap.json"
        self.manifest()
        self.config.write_text(
            json.dumps(
                {
                    "account_id": ACCOUNT,
                    "host": "127.0.0.1",
                    "port": 3144,
                    "username": "heed",
                    "mailbox": self.mailbox,
                    "transport": "local_plaintext",
                }
            )
        )
        self.report["environment"]["profile_filesystem"] = command_output(
            ["findmnt", "-n", "-o", "FSTYPE", "-T", str(self.profile)]
        )
        self.report["environment"]["profile_free_bytes"] = shutil.disk_usage(self.profile).free
        self.art.stage("initial_sync")
        started = time.monotonic()
        self.report["online_startup"] = self.start_core(online=not bool(self.args.fault))
        if self.args.fault:
            if self.args.fault == "core":
                self.core.process.kill()
                self.call("hello")
            if self.args.fault == "monitor":
                self.monitor.thread.join(timeout=2)
                self.stop_core()
            raise RuntimeError("injected failure before cleanup/publication")
        before = {"generation": 0, "status_events": 0, "status_sequence": 0}
        initial = self.wait_sync(before, started, initial=True)
        self.report["initial_sync"] = initial
        state = initial["state"]
        assert state["active"] == self.args.messages and state["cached"] == 0
        assert state["uidvalidity"] == epoch and state["uidnext"] == server["uidnext"]
        assert tuple(state["report"][key] for key in ("inserted", "updated", "deactivated")) == (
            self.args.messages,
            0,
            0,
        )
        self.report["storage_headers_bytes"] = sizes(self.database)
        self.art.stage("pagination_baseline")
        ids, entries, self.report["pagination_baseline"] = self.pages(
            uid_indices, headers_only=True
        )
        assert self.report["pagination_baseline"]["tied_page_boundaries"] > 0
        self.art.stage("search_headers")
        middle_uid = server["uids"][self.args.messages // 2]
        middle = uid_indices[middle_uid]
        self.report["search_headers"] = {
            "unique": self.search("unique", f"item{middle:08d}", [ids[middle_uid]]),
            "common": self.search("common", "Scale", [entry["id"] for entry in entries[:100]]),
            "missing": self.search("missing", "nosuchscaletoken", []),
        }
        self.art.stage("unchanged_rotation")
        rounds = []
        while True:
            result = self.sync(server["uidnext"] - 1)
            assert all(
                result["state"]["report"][key] == 0
                for key in ("inserted", "updated", "deactivated")
            )
            assert result["state"]["active"] == self.args.messages
            rounds.append(result)
            if result["state"]["history_cursor_uid"] == 1:
                break
            assert len(rounds) <= math.ceil(server["uidnext"] / 1000)
        # Read-only identity verification once per complete rotation, not during every measured round.
        with closing(sqlite3.connect(f"{self.database.as_uri()}?mode=ro", uri=True)) as connection:
            assert (
                dict(connection.execute("SELECT uid,id FROM mailbox_entries WHERE active=1")) == ids
            )
        self.report["unchanged_rotation"] = {
            "rounds": len(rounds),
            "seconds": sum(row["seconds"] for row in rounds),
            "latency": distribution([row["seconds"] * 1000 for row in rounds]),
        }
        self.art.stage("changed_rotation")
        ordered = server["uids"]
        positions = [0, len(ordered) // 2, len(ordered) - 1500, len(ordered) - 10]
        changed = [ordered[pos] for pos in positions]
        removed = [ordered[pos + 1] for pos in positions]
        assert len(set(changed + removed)) == 8
        final_indices = {uid: index for uid, index in uid_indices.items() if uid not in removed}
        with remote() as client:
            assert client.select(self.mailbox)[0] == "OK"
            assert (
                client.uid("STORE", ",".join(map(str, changed)), "+FLAGS.SILENT", "(\\Seen)")[0]
                == "OK"
            )
            assert (
                client.uid("STORE", ",".join(map(str, removed)), "+FLAGS.SILENT", "(\\Deleted)")[0]
                == "OK"
            )
            assert client.expunge()[0] == "OK"
            for index in range(self.args.messages + 1, self.args.messages + 6):
                validity, uid, _ = append(client, self.mailbox, index)
                assert validity == epoch and uid not in uid_indices
                final_indices[uid] = index
            final_server = server_state(client, self.mailbox)
            assert (
                set(final_server["uids"]) == set(final_indices)
                and final_server["uidvalidity"] == epoch
            )
            kind, seen = client.uid("SEARCH", None, "SEEN")
            assert kind == "OK" and set(map(int, seen[0].split())) == set(changed)
            atomic_json(self.art.path / "server-final.json", final_server)
        totals, change_rounds = [0, 0, 0], []
        while True:
            result = self.sync(final_server["uidnext"] - 1)
            totals = [
                total + result["state"]["report"][key]
                for total, key in zip(totals, ("inserted", "updated", "deactivated"))
            ]
            change_rounds.append(result)
            if result["state"]["history_cursor_uid"] == 1:
                break
            assert len(change_rounds) <= math.ceil(final_server["uidnext"] / 1000)
        assert totals == [5, 4, 4]
        assert change_rounds[0]["state"]["report"]["updated"] < 4, (
            "must exercise changes outside next history range"
        )
        self.report["changed_rotation"] = {
            "rounds": len(change_rounds),
            "seconds": sum(row["seconds"] for row in change_rounds),
            "totals": totals,
            "seen_uids": changed,
            "deleted_uids": removed,
            "first_round": change_rounds[0],
        }
        result = self.sync(final_server["uidnext"] - 1)
        assert all(
            result["state"]["report"][key] == 0 for key in ("inserted", "updated", "deactivated")
        )
        self.report["post_change_noop"] = result
        self.art.stage("pagination_final")
        final_ids, final_entries, self.report["pagination_final"] = self.pages(
            final_indices, previous=ids, headers_only=True
        )
        assert {entry["uid"] for entry in final_entries if "\\Seen" in entry["flags"]} == set(
            changed
        )
        for uid in removed:
            detail, _ = self.call("get_message", {"id": ids[uid]})
            assert detail is None
            found, _ = self.call("search", {"query": f"item{uid_indices[uid]:08d}"})
            assert not found
        self.art.stage("body")
        retained_uid = ordered[len(ordered) // 3]
        retained_id, body_index = ids[retained_uid], uid_indices[retained_uid]
        token = f"bodytoken{body_index:08d}"
        detail, _ = self.call("get_message", {"id": retained_id})
        assert detail["body"] is None
        found, _ = self.call("search", {"query": token})
        assert not found
        _, fetch_ms = self.call("fetch_body", {"id": retained_id})
        detail, read_ms = self.call("get_message", {"id": retained_id})
        assert token in detail["body"] and detail["id"] == retained_id
        found, search_ms = self.call("search", {"query": token})
        assert [entry["id"] for entry in found] == [retained_id]
        assert self.snapshot()["cached"] == 1
        self.report["body"] = {
            "cached_messages": 1,
            "fetch_ms": fetch_ms,
            "read_ms": read_ms,
            "search_ms": search_ms,
        }
        self.report["storage_before_priority_bytes"] = sizes(self.database)
        self.art.stage("priority_first")
        first, first_ms = self.call("list_priority", {"limit": 100})
        self.art.stage("priority_reuse")
        second, second_ms = self.call("list_priority", {"limit": 100})
        assert (
            first["mode"] == second["mode"]
            and first["source_revision"] == second["source_revision"]
        )
        reasons = set()
        for page in (first, second):
            for item in page["items"]:
                score = item["priority"]
                if page["mode"] == "priority":
                    assert score["feature_version"] == score["model_version"] == 1
                    assert sum(reason["points"] for reason in score["reasons"]) == score["score"]
                    reasons.update(reason["code"] for reason in score["reasons"])
                else:
                    assert score is None and page["fallback_reason"]
            if page["mode"] != "priority":
                chronological, _ = self.call("list_messages", {"limit": 100})
                assert [item["id"] for item in page["items"]] == [
                    item["id"] for item in chronological["items"]
                ]
        assert reasons <= {
            "unread",
            "recent_48h",
            "recent_week",
            "sender_opened_before",
            "sender_positive_feedback",
            "sender_negative_feedback",
            "explicit_priority_up",
            "explicit_priority_down",
        }
        self.report["priority"] = {
            "first_ms": first_ms,
            "reuse_ms": second_ms,
            "mode": first["mode"],
            "source_revision": first["source_revision"],
            "reason_codes": sorted(reasons),
            "sample": first["items"][0],
            "fallback_reason": first["fallback_reason"],
        }
        self.report["storage_live_bytes"] = sizes(self.database)
        self.stop_core()
        self.report["storage_closed_bytes"] = sizes(self.database)
        self.art.stage("offline_restart")
        self.report["offline_startup"] = self.start_core(online=False)
        assert "fetch_body" not in self.report["offline_startup"]["hello"]["capabilities"]
        page, list_ms = self.call("list_messages", {"limit": 100})
        assert [entry["id"] for entry in page["items"]] == [
            entry["id"] for entry in final_entries[:100]
        ]
        offline, read_ms = self.call("get_message", {"id": retained_id})
        assert offline == detail
        found, search_ms = self.call("search", {"query": token})
        assert [entry["id"] for entry in found] == [retained_id]
        self.report["offline"] = {"list_ms": list_ms, "read_ms": read_ms, "search_ms": search_ms}
        self.stop_core()
        self.report["storage_offline_closed_bytes"] = sizes(self.database)
        with closing(sqlite3.connect(f"{self.database.as_uri()}?mode=ro", uri=True)) as connection:
            assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            assert connection.execute(
                "SELECT count(*),count(DISTINCT uid),count(body) FROM mailbox_entries WHERE active=1"
            ).fetchone() == (self.args.messages + 1, self.args.messages + 1, 1)
        self.report["integrity_check"] = "ok"

    def cleanup(self):
        errors = []
        try:
            self.stop_core()
        except BaseException as error:
            errors.append("core/monitor: " + str(error))
        if self.created:
            try:
                if self.args.fault == "cleanup":
                    raise RuntimeError(
                        "injected DELETE failure; mailbox retained for explicit recovery"
                    )
                with remote() as client:
                    assert client.delete(self.mailbox)[0] == "OK", "DELETE rejected"
                self.created = False
                self.creation_state = "deleted"
            except BaseException as error:
                errors.append("mailbox: " + str(error))
        elif self.creation_state in ("intent", "unknown"):
            # Never infer ownership from a random name or an ambiguous reply.
            # Confirm absence, or retain an explicit unresolved resource.
            try:
                with remote() as client:
                    kind, rows = client.list(pattern=self.mailbox)
                    assert kind == "OK", "could not inspect unknown CREATE"
                self.unknown_mailbox_exists = any(rows)
                if self.unknown_mailbox_exists:
                    errors.append(
                        "mailbox: CREATE outcome unknown; exact mailbox exists, ownership needs manual review"
                    )
                else:
                    self.creation_state = "absent_after_unknown"
            except BaseException as error:
                errors.append("mailbox: unresolved CREATE: " + str(error))
        if self.profile:
            try:
                shutil.rmtree(self.profile)
                self.profile = None
            except BaseException as error:
                errors.append("profile: " + str(error))
        self.manifest()
        self.art.record("cleanup", errors=errors, complete=not errors)
        return errors

    def run(self):
        failure, cleanup_errors = None, []

        def deadline(_signal, _frame):
            raise TimeoutError("whole-run deadline")

        previous = signal.signal(signal.SIGALRM, deadline)
        signal.setitimer(signal.ITIMER_REAL, self.args.overall_seconds)
        try:
            self.execute()
        except BaseException as error:
            failure = {
                "stage": self.art.phase,
                "error_type": type(error).__name__,
                "message": str(error),
            }
            self.art.record("failures", **failure)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)
            cleanup_errors = self.cleanup()
        self.report["cleanup_complete"] = not cleanup_errors
        self.report["total_seconds"] = time.monotonic() - self.art.started
        if failure or cleanup_errors:
            atomic_json(
                self.art.path / "failure.json",
                {
                    "failure": failure,
                    "cleanup_errors": cleanup_errors,
                    "partial_report": self.report,
                },
            )
            return 1
        try:
            atomic_json(self.art.path / "report.json", self.report)
        except BaseException as error:
            atomic_json(
                self.art.path / "failure.json",
                {
                    "failure": {"stage": "publish", "error_type": type(error).__name__},
                    "partial_report": self.report,
                },
            )
            return 1
        print(
            json.dumps(
                {
                    "report": str(self.art.path / "report.json"),
                    "messages": self.args.messages,
                    "cleanup_complete": True,
                }
            )
        )
        return 0


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, default=ROOT / "target/release/heed-core")
    parser.add_argument("--messages", type=int, default=100_000)
    parser.add_argument(
        "--batch-size", type=int, default=100, help="1–100 synthetic messages per MULTIAPPEND"
    )
    parser.add_argument("--artifacts", type=Path, required=True, help="new report directory")
    parser.add_argument(
        "--deadline-seconds", type=int, default=1800, help="per preparation/sync/pagination phase"
    )
    parser.add_argument(
        "--overall-seconds",
        type=int,
        default=3600,
        help="whole measurement deadline, excluding bounded cleanup",
    )
    parser.add_argument(
        "--fault", choices=("prepare", "core", "monitor", "cleanup"), help=argparse.SUPPRESS
    )
    args = parser.parse_args(argv)
    if (
        not __debug__
        or sys.platform != "linux"
        or not 2005 <= args.messages <= 200_000
        or not 1 <= args.batch_size <= 100
        or args.deadline_seconds < 30
        or args.overall_seconds < 30
    ):
        parser.error(
            "requires Linux, assertions enabled, 2005–200000 messages, batches 1–100 and deadlines >=30 seconds"
        )
    args.core = args.core.resolve(strict=True)
    return args


def main():
    args = parse_args()
    os.environ.update(
        HEED_IMAP_PASSWORD=PASSWORD, HEED_POLL_SECONDS="3600", HEED_IMAP_READ_TIMEOUT_SECONDS="30"
    )
    return Run(args).run()


if __name__ == "__main__":
    sys.exit(main())
