"""Synthetic cache setup and stopped-process checks for Windows password recovery."""

import hashlib
import json
import sqlite3
from contextlib import closing
from pathlib import Path


def recovery_fixture(mailbox, account):
    with mailbox.connect() as client:
        assert client.select(mailbox.name, readonly=True)[0] == "OK"
        status, uids = client.uid("search", None, "ALL")
        assert status == "OK" and uids == [b"1"], "fresh synthetic mailbox must contain only UID 1"
        validity = int(client.response("UIDVALIDITY")[1][0])
        next_uid = int(client.response("UIDNEXT")[1][0])
        assert validity > 0 and next_uid == 2
    return {
        "account_id": account,
        "mailbox": mailbox.name,
        "uidvalidity": validity,
        "uidnext": next_uid,
        "complete": True,
        "entries": [
            {
                "uid": 1,
                "internal_date": 1700000000,
                "sender": "test@example.test",
                "subject": "Online GUI probe",
                "body": "Fetched network body",
                "flags": [],
            }
        ],
    }


def validate_recovery_state(root, report, account, mailbox, port):
    profile = root / "Heed profile 资料"
    config = (profile / "imap.json").read_bytes()
    assert hashlib.sha256(config).hexdigest() == report["config_before_sha256"]
    assert json.loads(config) == {
        "account_id": account,
        "host": "127.0.0.1",
        "port": port,
        "username": "heed",
        "mailbox": mailbox,
        "transport": "local_plaintext",
    }

    def owned_path(field, directory):
        path = Path(report[field].removeprefix("\\\\?\\"))
        assert path.parent == profile / directory
        return path

    pending, final = owned_path("pending_backup", "backups"), owned_path("backup", "backups")
    assert pending != final
    exported = [
        json.loads(line)
        for line in owned_path("export", "exports").read_text(encoding="utf-8").splitlines()
    ]
    correction = report.get("scenario") == "password-correction"
    assert sum(e["kind"] == "opened" for e in exported) == (3 if correction else 2)
    assert all(
        set(e) == {"format_version", "sequence", "occurred_at", "entry_id", "kind"}
        and e["format_version"] == 1
        for e in exported
    )
    assert [e["sequence"] for e in exported] == sorted({e["sequence"] for e in exported})
    original_identity = original_events = None
    rejected = owned_path("rejected_backup", "backups") if correction else None
    if correction:
        assert len({pending, rejected, final}) == 3
    checkpoints = [(pending, "pending")]
    if correction:
        checkpoints.append((rejected, "pending"))
    checkpoints += [(final, "remote_confirmed"), (profile / "heed.db", "remote_confirmed")]
    for path, expected_status in checkpoints:
        with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)) as db:
            assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            entries = db.execute(
                "SELECT subject,body FROM mailbox_entries WHERE active=1 ORDER BY subject"
            ).fetchall()
            assert ("Online GUI probe", "Fetched network body") in entries
            assert len(entries) == (1 if path in (pending, rejected) else 2)
            if path not in (pending, rejected):
                assert entries[0] == ("New arrival probe", None)
            rows = db.execute(
                "SELECT o.id,o.command_id,o.entry_id,m.account_id,m.server_name,e.uidvalidity,e.uid,o.desired_state,o.status "
                "FROM operation_outbox o JOIN mailbox_entries e ON e.id=o.entry_id JOIN mailboxes m ON m.id=e.mailbox_id ORDER BY o.id"
            ).fetchall()
            assert len(rows) == 1 and rows[0][3:5] == (account, mailbox)
            assert rows[0][-2:] == ("seen", expected_status)
            saved = {
                r[0]: r[1:]
                for r in db.execute(
                    "SELECT sequence,occurred_at,entry_id,kind FROM interaction_events"
                )
            }
            if path == pending:
                original_identity, original_events = rows[0][:-1], saved
                assert sum(e[-1] == "opened" for e in saved.values()) == 1
            else:
                assert rows[0][:-1] == original_identity, (
                    "recovery replaced the original offline intent"
                )
                assert all(saved[k] == v for k, v in original_events.items())
                if path == rejected:
                    assert sum(e[-1] == "opened" for e in saved.values()) == 2
                    assert db.execute("SELECT phase,error_code FROM sync_status").fetchall() == [
                        ("error", "imap_login_rejected")
                    ]
                else:
                    assert all(
                        saved[e["sequence"]] == (e["occurred_at"], e["entry_id"], e["kind"])
                        for e in exported
                    )
    return {
        "pending_to_confirmed_identity_preserved": True,
        "cached_body_preserved": True,
        "rejected_login_checkpoint": correction,
        "database_and_backups_integrity": True,
        "events_preserved": len(exported),
        "config_unchanged": True,
    }
