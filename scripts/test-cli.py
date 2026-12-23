#!/usr/bin/env python3
"""Exercise the scriptable CLI against a local IMAP implementation."""

import argparse
import imaplib
import json
import os
import subprocess
import tempfile
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CLI = ROOT / "scripts" / "heed-cli.py"
PASSWORD = "heed-test-password"


def invoke(database: Path, config: Path, *command: str, online: bool = False):
    args = ["python3", str(CLI), "--db", str(database)]
    if online:
        args += ["--config", str(config)]
    result = subprocess.run(
        args + list(command),
        capture_output=True,
        text=True,
        check=False,
        env={**os.environ, "HEED_IMAP_PASSWORD": PASSWORD},
        timeout=30,
    )
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3143)
    args = parser.parse_args()
    mailbox = "HeedCLI-" + uuid.uuid4().hex[:12]
    subject = "CLI probe " + uuid.uuid4().hex[:8]
    raw = (
        f"From: heed@localhost\r\nTo: heed@localhost\r\n"
        f"Message-ID: <{uuid.uuid4()}@localhost>\r\n"
        f"Subject: {subject}\r\n\r\nCLI body probe.\r\n"
    ).encode()
    with imaplib.IMAP4("127.0.0.1", args.port) as imap:
        imap.login("heed", PASSWORD)
        assert imap.create(mailbox)[0] == "OK"
        assert imap.append(mailbox, None, None, raw)[0] == "OK"
    try:
        with tempfile.TemporaryDirectory(prefix="heed-cli-") as temporary:
            folder = Path(temporary)
            database = folder / "heed.db"
            config = folder / "imap.json"
            config.write_text(
                json.dumps(
                    {
                        "account_id": "cli-probe",
                        "host": "127.0.0.1",
                        "port": args.port,
                        "username": "heed",
                        "mailbox": mailbox,
                        "transport": "local_plaintext",
                    }
                )
            )
            report = invoke(database, config, "sync", online=True)
            assert report["inserted"] == 1, report
            status = invoke(database, config, "status", online=True)
            assert status["phase"] == "idle" and status["next_attempt_at"] is None, status
            listing = invoke(database, config, "list")
            assert len(listing["items"]) == 1, listing
            entry = listing["items"][0]
            assert entry["subject"] == subject
            assert invoke(database, config, "search", subject)[0]["id"] == entry["id"]
            detail = invoke(database, config, "read", entry["id"], "--fetch", online=True)
            assert detail["body"].strip() == "CLI body probe.", detail
            assert invoke(database, config, "read", entry["id"])["body"] == detail["body"]
            operation = invoke(database, config, "seen", entry["id"], online=True)
            assert operation["status"] == "remote_confirmed", operation
            assert (
                invoke(database, config, "operation", operation["command_id"])["status"]
                == "remote_confirmed"
            )
            repeated = invoke(
                database,
                config,
                "seen",
                entry["id"],
                "--command-id",
                operation["command_id"],
                online=True,
            )
            assert repeated["id"] == operation["id"], repeated
            with imaplib.IMAP4("127.0.0.1", args.port) as imap:
                imap.login("heed", PASSWORD)
                imap.select(mailbox)
                flags = imap.uid("FETCH", str(entry["uid"]), "(FLAGS)")[1][0]
                assert b"\\Seen" in flags, flags
            cleared = invoke(database, config, "unseen", entry["id"], online=True)
            assert cleared["status"] == "remote_confirmed", cleared
            with imaplib.IMAP4("127.0.0.1", args.port) as imap:
                imap.login("heed", PASSWORD)
                imap.select(mailbox)
                flags = imap.uid("FETCH", str(entry["uid"]), "(FLAGS)")[1][0]
                assert b"\\Seen" not in flags, flags
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "inserted": report["inserted"],
                        "sync_status": status["phase"],
                        "read_cached": True,
                        "seen": operation["status"],
                        "unseen": cleared["status"],
                        "idempotent": True,
                    }
                )
            )
            # A genuine LOGIN refusal is distinct from transport failure, but not
            # proof that a password (rather than server/account policy) is wrong.
            before_detail = invoke(database, config, "read", entry["id"])
            before_operation = invoke(database, config, "operation", cleared["command_id"])
            failed_login = subprocess.run(
                ["python3", str(CLI), "--db", str(database), "--config", str(config), "sync"],
                capture_output=True,
                text=True,
                check=False,
                env={**os.environ, "HEED_IMAP_PASSWORD": "deliberately-wrong-test-password"},
                timeout=30,
            )
            assert failed_login.returncode != 0
            assert "imap_login_rejected" in failed_login.stderr
            assert "deliberately-wrong-test-password" not in failed_login.stderr
            refused = invoke(database, config, "status", online=True)
            assert refused["phase"] == "error" and refused["error_code"] == "imap_login_rejected", (
                refused
            )
            assert refused["last_success_at"] == status["last_success_at"]
            meaning = invoke(database, config, "status", "--explain", online=True)
            contract = json.loads((ROOT / "shared/sync-errors.json").read_text())
            assert meaning == {
                "status": refused,
                "meaning_version": contract["version"],
                "meaning": contract["errors"]["imap_login_rejected"],
            }
            assert invoke(database, config, "read", entry["id"]) == before_detail
            assert invoke(database, config, "operation", cleared["command_id"]) == before_operation
            recovered = invoke(database, config, "sync", online=True)
            assert recovered["inserted"] == 0
            restored = invoke(database, config, "status", "--explain", online=True)
            assert (
                restored["status"]["phase"] == "idle" and restored["status"]["error_code"] is None
            )
            assert restored["meaning"] is None
            assert invoke(database, config, "read", entry["id"]) == before_detail
            assert invoke(database, config, "operation", cleared["command_id"]) == before_operation
            print(
                json.dumps(
                    {
                        "port": args.port,
                        "login_refusal_classified": True,
                        "shared_cli_meaning": True,
                        "credentials_recovered": True,
                        "cached_mail_and_operation_preserved": True,
                    }
                )
            )
            bad_config = folder / "unreachable.json"
            bad_config.write_text(
                json.dumps(
                    {
                        "account_id": "cli-unreachable",
                        "host": "127.0.0.1",
                        "port": 39999,
                        "username": "heed",
                        "mailbox": "INBOX",
                        "transport": "local_plaintext",
                    }
                )
            )
            failed = subprocess.run(
                ["python3", str(CLI), "--db", str(database), "--config", str(bad_config), "sync"],
                capture_output=True,
                text=True,
                check=False,
                env={**os.environ, "HEED_IMAP_PASSWORD": PASSWORD},
                timeout=30,
            )
            assert failed.returncode != 0, failed.stdout
            error_status = invoke(database, bad_config, "status", online=True)
            assert error_status["phase"] == "error", error_status
            assert error_status["error_code"] == "imap_sync_failed", error_status
            assert error_status["next_attempt_at"] is None, error_status
            generic = invoke(database, bad_config, "status", "--explain", online=True)
            assert generic["meaning"] == contract["errors"]["imap_sync_failed"]
    finally:
        with imaplib.IMAP4("127.0.0.1", args.port) as imap:
            imap.login("heed", PASSWORD)
            imap.delete(mailbox)


if __name__ == "__main__":
    main()
