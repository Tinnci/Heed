#!/usr/bin/env python3
"""Replay a partial historical interval after its cursor has already advanced.

Synthetic loopback mailboxes only. No SMTP or product state/algorithm changes.
"""

import argparse
import hashlib
import imaplib
import importlib.util
import json
import os
import shutil
import sqlite3
import subprocess
import threading
import time
import uuid
from contextlib import closing
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def module(name, file):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / file)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


cli = module("cli", "heed-cli.py")
recovery = module("recovery", "test-sync-recovery.py")
# Reuse only the evidence writer and bounded APPENDUID decoder, not the benchmark runner.
scale = module("scale", "benchmark-mailbox.py")
ACCOUNT = "history-recovery"


def snapshot(database):
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True, timeout=5)) as db:
        db.execute("BEGIN")
        mailbox = db.execute(
            "SELECT uidvalidity,uidnext,sync_generation,history_cursor_uid,scan_in_progress FROM mailboxes"
        ).fetchone()
        status = db.execute("SELECT phase,last_report_json,error_code FROM sync_status").fetchone()
        events = db.execute(
            "SELECT count(*) FROM change_log WHERE kind='sync_status_updated'"
        ).fetchone()[0]
        return {
            "validity": mailbox[0] if mailbox else None,
            "next_uid": mailbox[1] if mailbox else None,
            "generation": mailbox[2] if mailbox else 0,
            "cursor": mailbox[3] if mailbox else 1,
            "incomplete": bool(mailbox and mailbox[4]),
            "phase": status[0] if status else None,
            "report": json.loads(status[1]) if status and status[1] else None,
            "events": events,
            "error_code": status[2] if status else None,
        }


def completed_attempt(before, after):
    return (
        after["phase"] == "idle"
        and after["events"] == before["events"] + 2
        and after["generation"] > before["generation"]
        and not after["incomplete"]
        and after["report"] is not None
    )


def publish(path, value):
    try:
        scale.atomic_json(path / "report.json", value)
    except BaseException as error:
        scale.atomic_json(path / "failure.json", {"phase": "publish", "error": str(error)})
        raise


def exercise(args, fault, artifacts, hook=lambda stage: None):
    mailbox = "HeedHistory-" + uuid.uuid4().hex
    profile = ROOT / ".cache" / ("heed-history-" + uuid.uuid4().hex)
    profile_created = False
    database, config = profile / "heed.db", profile / "imap.json"
    core = None
    creation = "not_attempted"
    pids, states, trace, cleanup_errors = [], [], [], []
    proxy = thread = None
    started = time.monotonic()
    result = {"port": args.port, "fault": fault, "messages": 3205, "phase": "prepare"}
    artifacts.mkdir()

    def manifest():
        scale.atomic_json(
            artifacts / "resources.json",
            {
                "port": args.port,
                "mailbox": mailbox,
                "creation": creation,
                "profile": str(profile) if profile.exists() else None,
                "profile_created": profile_created,
                "core_pids": pids,
                "recovery": "Only clean this exact private resource after checking ownership and live PIDs; unknown CREATE is not permission to delete.",
            },
        )

    def remote():
        client = imaplib.IMAP4("127.0.0.1", args.port, timeout=10)
        try:
            client.login("heed", "heed-test-password")
        except BaseException:
            client.shutdown()
            raise
        return client

    def start(config_path):
        nonlocal core
        core = cli.Core.__new__(cli.Core)
        try:
            cli.Core.__init__(core, args.core, database, config_path)
        finally:
            if hasattr(core, "process"):
                pids.append(core.process.pid)
            else:
                core = None
            manifest()

    def stop(kill=False):
        nonlocal core
        if core is not None:
            owned, core = core, None
            if kill:
                owned.process.kill()
                owned.process.wait(timeout=5)
                result["killed_core_exit_code"] = owned.process.returncode
                assert owned.process.returncode == -9
                for stream in (owned.process.stdin, owned.process.stdout, owned.process.stderr):
                    stream.close()
            elif owned.process.poll() is None or not owned.process.stderr.closed:
                owned.close()

    def state(label):
        value = snapshot(database)
        states.append({"label": label, "elapsed_seconds": time.monotonic() - started, **value})
        scale.atomic_json(artifacts / "states.json", states)
        return value

    def completed(before):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            value = snapshot(database)
            # A persisted error from the interrupted process can remain visible
            # until the new worker begins. Only a new attempt's error is fatal.
            assert not (value["phase"] == "error" and value["events"] > before["events"]), value
            assert value["events"] <= before["events"] + 2, "unexpected extra attempt"
            if completed_attempt(before, value):
                rpc = core.call("get_sync_status", {"account_id": ACCOUNT, "mailbox": mailbox})
                assert rpc["phase"] == "idle" and rpc["last_report"] == value["report"]
                return value
            time.sleep(0.05)
        raise TimeoutError("new completed sync round not observed")

    def entries():
        found, cursor, previous = {}, None, None
        while True:
            page = core.call("list_messages", {"limit": 100, "cursor": cursor})
            for entry in page["items"]:
                key = (entry["internal_date"], entry["id"])
                assert previous is None or previous > key
                assert entry["uid"] not in found
                found[entry["uid"]], previous = entry, key
            cursor = page["next_cursor"]
            if cursor is None:
                return found

    def same_ids(current, original, removed=()):
        assert set(current) == set(original) - set(removed)
        assert all(entry["id"] == original[uid]["id"] for uid, entry in current.items())

    def changes(value, expected):
        assert [
            value["report"][key] for key in ("inserted", "updated", "deactivated")
        ] == expected, value

    manifest()
    error = None
    try:
        profile.mkdir(mode=0o700)
        profile_created = True
        manifest()
        hook("profile_created")
        proxy = recovery.Proxy(args.port)
        thread = threading.Thread(target=proxy.serve_forever, daemon=True)
        thread.start()
        with remote() as client:
            creation = "intent"
            manifest()
            try:
                kind, _ = client.create(mailbox)
            except BaseException:
                creation = "unknown"
                manifest()
                raise
            creation = "confirmed" if kind == "OK" else "rejected"
            manifest()
            assert kind == "OK"
            caps = client.capability()
            assert caps[0] == "OK"
            result["capabilities_after_login"] = caps[1][0].decode().split()
            # Single APPEND works on both implementations; use UIDPLUS receipts,
            # then verify exact UIDs required by this deliberately fixed boundary.
            uids, validity = [], None
            for index in range(1, 3206):
                assert time.monotonic() - started < 180, "preparation deadline"
                raw = (
                    f"From: heed@localhost\r\nTo: heed@localhost\r\n"
                    f"Message-ID: <history-{index}@example.test>\r\nSubject: History {index}\r\n"
                    f"\r\nHistorical cache {index}.\r\n"
                ).encode()
                kind, reply = client.append(
                    mailbox, None, imaplib.Time2Internaldate(1700000000 + index), raw
                )
                assert kind == "OK"
                epoch, returned = scale.append_uids(reply, 1)
                assert validity is None or validity == epoch
                validity = epoch
                uids.extend(returned)
            assert uids == list(range(1, 3206)), (
                "test requires this exact UID layout; never infer it without receipts"
            )
            assert client.select(mailbox, readonly=True)[1] == [b"3205"]
            assert int(client.response("UIDVALIDITY")[1][0]) == validity
            assert int(client.response("UIDNEXT")[1][0]) == 3206
            kind, values = client.uid("SEARCH", None, "ALL")
            assert kind == "OK" and list(map(int, values[0].split())) == uids
        result["preparation_seconds"] = time.monotonic() - started
        result["uidvalidity"] = validity
        config.write_text(
            json.dumps(
                {
                    "account_id": ACCOUNT,
                    "host": "127.0.0.1",
                    "port": proxy.server_address[1],
                    "username": "heed",
                    "mailbox": mailbox,
                    "transport": "local_plaintext",
                }
            )
        )
        result["phase"] = "baseline"
        start(config)
        baseline = completed({"events": 0, "generation": 0})
        changes(baseline, [3205, 0, 0])
        assert baseline["cursor"] == 1
        original = entries()
        assert set(original) == set(uids)
        core.call("fetch_body", {"id": original[1002]["id"]})
        core.call("fetch_body", {"id": original[1901]["id"]})
        before = state("before_cursor_advance")
        core.call("sync_now")
        advanced = completed(before)
        changes(advanced, [0, 0, 0])
        assert advanced["cursor"] == 1001
        stop()
        with remote() as client:
            assert client.select(mailbox)[0] == "OK"
            assert client.uid("STORE", "1001,1901", "+FLAGS.SILENT", "(\\Seen)")[0] == "OK"
            assert client.uid("STORE", "1002,2102,2206", "+FLAGS.SILENT", "(\\Deleted)")[0] == "OK"
            assert client.expunge()[0] == "OK"
        result["phase"] = "interrupt_history"
        # Recent 2206..3205 must pass untouched; skip only the first historical
        # FETCH, then interrupt the second within 1001..2000.
        proxy.arm(fault, skip_fetches=1, fetch_range=(1001, 2000))
        before_fault = state("before_fault_attempt")
        start(config)
        assert proxy.hit.wait(15), "historical second page not reached"
        trace = list(proxy.fetch_trace)
        scale.atomic_json(artifacts / "fetch-trace.json", trace)
        eligible = [row for row in trace if row["eligible"]]
        assert len(eligible) == 2 and not eligible[0]["interrupted"] and eligible[1]["interrupted"]
        assert len([row for row in trace if not row["eligible"]]) == 10
        assert eligible[0]["uids"].split(",")[0] == "1001"
        assert set(map(int, eligible[0]["uids"].split(","))) == {1001, *range(1003, 1102)}
        assert eligible[1]["uids"].split(",")[0] == "1102"
        if fault == "drop":
            deadline = time.monotonic() + 5
            while snapshot(database)["phase"] != "error":
                assert time.monotonic() < deadline
                time.sleep(0.02)
        partial = state("interrupted_history")
        assert partial["cursor"] == 1001 and partial["incomplete"]
        assert partial["phase"] == ("error" if fault == "drop" else "running")
        assert partial["events"] == before_fault["events"] + (2 if fault == "drop" else 1)
        if fault == "drop":
            assert partial["error_code"] == "imap_sync_failed"
        assert (
            core.call("get_message", {"id": original[1002]["id"]})["body"].strip()
            == "Historical cache 1002."
        )
        # Stop before full fact inspection. The five-second bound keeps both
        # the proxy's 15s hold timeout and core's 10s error retry out of this window.
        result["fault_to_stop_seconds"] = time.monotonic() - proxy.hit_at
        assert result["fault_to_stop_seconds"] < 5
        assert snapshot(database) == partial
        if fault == "hold":
            assert proxy.holding.is_set() and core.process.poll() is None
        stop(kill=fault == "hold")
        proxy.release.set()
        assert snapshot(database) == partial, "facts changed before writer stopped"
        with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
            committed = {
                row[0]
                for row in db.execute(
                    "SELECT uid FROM mailbox_entries WHERE seen_generation=?",
                    (partial["generation"],),
                )
            }
            durable = {
                uid: {"id": identity, "flags": json.loads(flags)}
                for uid, identity, flags in db.execute(
                    "SELECT uid,id,flags FROM mailbox_entries WHERE active=1"
                )
            }
        scale.atomic_json(artifacts / "durable-facts.json", durable)
        assert committed == set(map(int, eligible[0]["uids"].split(","))) and len(committed) == 100
        same_ids(durable, original, removed=(2206,))
        assert "\\Seen" in durable[1001]["flags"] and "\\Seen" not in durable[1901]["flags"]
        persisted = state("writer_stopped")
        assert persisted["cursor"] == 1001 and persisted["incomplete"]
        result["phase"] = "offline_and_recover"
        start(None)
        current = entries()
        same_ids(current, original, removed=(2206,))
        assert all(current[uid]["flags"] == value["flags"] for uid, value in durable.items())
        assert (
            core.call("get_message", {"id": original[1002]["id"]})["body"].strip()
            == "Historical cache 1002."
        )
        offline = state("offline_restart")
        assert offline["cursor"] == 1001 and offline["incomplete"]
        assert offline["generation"] == partial["generation"]
        assert offline["phase"] == ("error" if fault == "drop" else "interrupted")
        stop()
        before = state("before_online_restart")
        start(config)
        resumed = completed(before)
        changes(resumed, [0, 1, 1])
        assert resumed["cursor"] == 2001 and resumed["validity"] == validity
        state("historical_interval_complete")
        current = entries()
        same_ids(current, original, removed=(1002, 2206))
        assert "\\Seen" in current[1001]["flags"] and "\\Seen" in current[1901]["flags"]
        assert core.call("get_message", {"id": original[1002]["id"]}) is None
        before = state("before_next_interval")
        core.call("sync_now")
        wrapped = completed(before)
        changes(wrapped, [0, 0, 1])
        assert wrapped["cursor"] == 1
        before = state("history_wrapped")
        core.call("sync_now")
        noop = completed(before)
        changes(noop, [0, 0, 0])
        assert noop["cursor"] == 1001
        final = entries()
        same_ids(final, original, removed=(1002, 2102, 2206))
        assert {uid for uid, entry in final.items() if "\\Seen" in entry["flags"]} == {1001, 1901}
        with remote() as client:
            assert client.select(mailbox, readonly=True)[0] == "OK"
            kind, values = client.uid("SEARCH", None, "ALL")
            assert kind == "OK" and set(map(int, values[0].split())) == set(final)
            kind, values = client.uid("SEARCH", None, "SEEN")
            assert kind == "OK" and set(map(int, values[0].split())) == {1001, 1901}
        state("final_noop")
        stop()
        start(None)
        same_ids(entries(), original, removed=(1002, 2102, 2206))
        assert (
            core.call("get_message", {"id": original[1901]["id"]})["body"].strip()
            == "Historical cache 1901."
        )
        result["retained_body_after_final_offline_restart"] = True
        stop()
        with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
            assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        result.update(
            phase="complete",
            final_messages=len(final),
            committed_history_rows=100,
            first_page_flag_persisted=True,
            historical_deletion_deferred=True,
            cursor_preserved=1001,
            cursor_after_recovery=2001,
            all_retained_identities_preserved=True,
            future_interval_deletion_deferred=True,
            offline_cache_preserved=True,
        )
    except BaseException as failure:
        error = {"type": type(failure).__name__, "message": str(failure), "phase": result["phase"]}
    finally:

        def cleanup_step(label, action):
            try:
                action()
            except BaseException as failure:
                cleanup_errors.append(label + ": " + str(failure))

        if proxy is not None:
            proxy.release.set()
        try:
            stop()
        except BaseException as failure:
            cleanup_errors.append(str(failure))
        if proxy is not None:
            if thread is not None and thread.ident is not None:
                cleanup_step("proxy shutdown", proxy.shutdown)
            cleanup_step("proxy close", proxy.server_close)
        if thread is not None and thread.ident is not None:
            cleanup_step("proxy thread", lambda: thread.join(timeout=5))
            if thread.is_alive():
                cleanup_errors.append("proxy thread still alive")
        try:
            if creation == "confirmed":
                with remote() as client:
                    assert client.delete(mailbox)[0] == "OK"
                creation = "deleted"
            elif creation in ("intent", "unknown"):
                with remote() as client:
                    kind, rows = client.list(pattern=mailbox)
                    assert kind == "OK" and not any(rows), "unknown CREATE needs ownership review"
                creation = "absent_after_unknown"
        except BaseException as failure:
            cleanup_errors.append(str(failure))
        if profile_created:
            cleanup_step("profile", lambda: shutil.rmtree(profile))
        cleanup_step("manifest", manifest)
    result.update(seconds=time.monotonic() - started, cleanup_complete=not cleanup_errors)
    if error or cleanup_errors:
        scale.atomic_json(
            artifacts / "failure.json",
            {"error": error, "cleanup_errors": cleanup_errors, "partial": result},
        )
        raise RuntimeError(f"{fault} failed; see {artifacts}/failure.json")
    publish(artifacts, result)
    print(json.dumps(result), flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, choices=(3143, 3144), default=3143)
    parser.add_argument("--core", type=Path, default=cli.DEFAULT_CORE)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    if not __debug__:
        parser.error("assertions must be enabled")
    args.core = args.core.resolve(strict=True)
    args.artifacts = args.artifacts.resolve()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    os.environ.update(
        HEED_IMAP_PASSWORD="heed-test-password",
        HEED_POLL_SECONDS="3600",
        HEED_IMAP_READ_TIMEOUT_SECONDS="30",
    )
    assert recovery.within_uid_range(b"1001,1101:1102", (1001, 2000))
    assert not recovery.within_uid_range(b"1:1102", (1001, 2000))
    assert not recovery.within_uid_range(b"1001:*", (1001, 2000))
    assert not recovery.within_uid_range(b"1001,,1002", (1001, 2000))
    results = [exercise(args, fault, args.artifacts / fault) for fault in ("drop", "hold")]
    publish(
        args.artifacts,
        {
            "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
            "source_status": subprocess.check_output(
                ["git", "status", "--short"], text=True
            ).strip(),
            "command": ["python3", *os.sys.argv],
            "server_version": "GreenMail 2.1.14 (repository test jar)"
            if args.port == 3143
            else subprocess.check_output(["dovecot", "--version"], text=True).strip(),
            "core_sha256": hashlib.sha256(args.core.read_bytes()).hexdigest(),
            "script_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "proxy_sha256": hashlib.sha256(
                (ROOT / "scripts/test-sync-recovery.py").read_bytes()
            ).hexdigest(),
            "results": results,
        },
    )


if __name__ == "__main__":
    main()
