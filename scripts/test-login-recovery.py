#!/usr/bin/env python3
"""Real LOGIN failure/recovery on a unique loopback mailbox; no real accounts."""

import argparse
import hashlib
import json
import os
import sqlite3
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

from gui_online import PASSWORD, local_mailbox
from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("heed_cli", ROOT / "scripts/heed-cli.py")


def snapshot(database):
    with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
        db.row_factory = sqlite3.Row
        db.execute("BEGIN")
        result = {}
        for table, order in [
            ("mailbox_entries", "id"),
            ("message_content", "entry_id"),
            ("operation_outbox", "id"),
            ("interaction_events", "sequence"),
        ]:
            result[table] = [
                {
                    key: value.hex() if isinstance(value, bytes) else value
                    for key, value in dict(row).items()
                    if key != "seen_generation"
                }
                for row in db.execute(f"SELECT * FROM {table} ORDER BY {order}")
            ]
        return result


def sequence(database):
    with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
        return db.execute("SELECT coalesce(max(sequence),0) FROM change_log").fetchone()[0]


def wait_status(core, params, predicate):
    deadline = time.monotonic() + 35
    while time.monotonic() < deadline:
        status = core.call("get_sync_status", params)
        if status and predicate(status):
            return status
        time.sleep(0.05)
    raise AssertionError(f"status timed out: {status}")


@contextmanager
def running(binary, database, config, password, diagnostics):
    os.environ["HEED_IMAP_PASSWORD"] = password
    core = cli.Core(binary, database, config)
    try:
        yield core
    finally:
        core.process.stdin.close()
        try:
            core.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            core.process.kill()
            core.process.wait(timeout=5)
            raise
        finally:
            stderr = core.process.stderr.read().decode()
            core.process.stdout.close()
            core.process.stderr.close()
            diagnostics.append(stderr)
        assert core.process.returncode == 0, stderr
        assert password not in stderr


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    binary = args.core.resolve(strict=True)
    for key in list(os.environ):
        if key.startswith("HEED_"):
            del os.environ[key]
    os.environ["HEED_POLL_SECONDS"] = "30"
    report = {
        "port": args.port,
        "core_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "real_account": False,
        "passed": False,
        "temporary_resources_cleaned": False,
        "diagnostics": [],
    }
    try:
        with (
            local_mailbox(args.port) as mailbox,
            tempfile.TemporaryDirectory(prefix="heed-login-recovery-") as temp,
        ):
            report["mailbox"] = mailbox.name
            root = Path(temp)
            database, config = root / "mail.db", root / "imap.json"
            params = {"account_id": "login-recovery", "mailbox": mailbox.name}
            config.write_text(
                json.dumps(
                    {
                        **params,
                        "host": "127.0.0.1",
                        "port": args.port,
                        "username": "heed",
                        "transport": "local_plaintext",
                    }
                )
            )
            with running(binary, database, config, PASSWORD, report["diagnostics"]) as core:
                wait_status(core, params, lambda s: s["phase"] == "idle")
                entry = core.call("list_messages")["items"][0]
                core.call("fetch_body", {"id": entry["id"]})
                for kind in ["shown", "opened"]:
                    core.call("record_interaction", {"entry_id": entry["id"], "kind": kind})
                core.call(
                    "set_seen",
                    {"entry_id": entry["id"], "command_id": "preserve-seen", "seen": True},
                )
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if (
                        core.call("get_operation", {"command_id": "preserve-seen"})["status"]
                        == "remote_confirmed"
                    ):
                        break
                    time.sleep(0.05)
                assert (
                    core.call("get_operation", {"command_id": "preserve-seen"})["status"]
                    == "remote_confirmed"
                )
            before = snapshot(database)
            assert before["message_content"] and len(before["interaction_events"]) == 2
            report["before"] = before
            # Single-round failure on an existing server-derived baseline.
            os.environ["HEED_IMAP_PASSWORD"] = "deliberately-wrong-test-password"
            failed = subprocess.run(
                [str(binary), "sync-incremental", str(database), str(config)],
                text=True,
                capture_output=True,
                timeout=20,
            )
            assert (
                failed.returncode != 0 and failed.stderr.strip() == "heed-core: imap_login_rejected"
            )
            assert snapshot(database) == before
            report["single_failure"] = {"exit_code": failed.returncode, "stderr": failed.stderr}
            # The same wrong credentials in the worker must use 10s then 20s.
            # Let the first retry occur naturally, without sync_now acceleration.
            with running(
                binary, database, config, "deliberately-wrong-test-password", report["diagnostics"]
            ) as core:
                first = wait_status(
                    core,
                    params,
                    lambda s: s["phase"] == "error" and s["next_attempt_at"] is not None,
                )
                first_sequence = sequence(database)
                second = wait_status(
                    core,
                    params,
                    lambda s: (
                        s["phase"] == "error"
                        and s["next_attempt_at"] - s["last_error_at"] == 20
                        and sequence(database) > first_sequence
                    ),
                )
                assert first["error_code"] == second["error_code"] == "imap_login_rejected"
                assert first["next_attempt_at"] - first["last_error_at"] == 10
                assert second["last_error_at"] >= first["next_attempt_at"]
                assert (
                    core.call("get_message", {"id": entry["id"]})["body"].strip()
                    == "Fetched network body"
                )
                assert (
                    core.call("search", {"query": "Fetched network body"})[0]["id"] == entry["id"]
                )
                assert (
                    core.call("get_operation", {"command_id": "preserve-seen"})["status"]
                    == "remote_confirmed"
                )
                assert snapshot(database) == before
                report["worker_failures"] = [first, second]
            assert snapshot(database) == before
            mailbox.append("Login recovery new arrival", "Recovery proves a fresh sync")
            cutoff = sequence(database)
            with running(binary, database, config, PASSWORD, report["diagnostics"]) as core:
                recovered = wait_status(
                    core,
                    params,
                    lambda s: (
                        s["phase"] == "idle"
                        and s["last_report"]["inserted"] == 1
                        and sequence(database) > cutoff
                    ),
                )
                assert recovered["error_code"] is None and recovered["last_error_at"] is None
                assert recovered["next_attempt_at"] - recovered["last_success_at"] == 30
                assert len(core.call("list_messages")["items"]) == 2
                assert (
                    core.call("get_message", {"id": entry["id"]})["body"].strip()
                    == "Fetched network body"
                )
                report["worker_recovered"] = recovered
            after = snapshot(database)
            assert all(row in after["mailbox_entries"] for row in before["mailbox_entries"])
            for table in ["message_content", "operation_outbox", "interaction_events"]:
                assert after[table] == before[table], table
            report["after"] = after
            with running(binary, database, None, PASSWORD, report["diagnostics"]) as core:
                assert (
                    core.call("get_message", {"id": entry["id"]})["body"].strip()
                    == "Fetched network body"
                )
            assert snapshot(database) == after
        report["temporary_resources_cleaned"] = True
        assert hashlib.sha256(binary.read_bytes()).hexdigest() == report["core_sha256"], (
            "core changed during replay"
        )
        report["passed"] = True
    finally:
        (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(
        json.dumps({key: report[key] for key in ["port", "passed", "temporary_resources_cleaned"]})
    )


if __name__ == "__main__":
    main()
