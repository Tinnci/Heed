#!/usr/bin/env python3
"""Exercise Heed's generic IMAP fallback against the two local test servers."""

import imaplib
import json
import os
import sqlite3
import subprocess
import tempfile
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORE = ROOT / "target/debug/heed-core"
PASSWORD = "heed-test-password"


def run_sync(database: Path, config: Path) -> dict:
    result = subprocess.run(
        [str(CORE), "sync-incremental", str(database), str(config)],
        env={**os.environ, "HEED_IMAP_PASSWORD": PASSWORD},
        capture_output=True,
        text=True,
        check=True,
    )
    return json.loads(result.stdout)


def exercise(server: str, port: int) -> dict:
    folder = "HeedProbe-" + uuid.uuid4().hex[:12]
    raw = (
        f"From: heed@localhost\r\n"
        f"To: heed@localhost\r\n"
        f"Message-ID: <{uuid.uuid4()}@localhost>\r\n"
        "Subject: Heed sync probe\r\n\r\nOne message.\r\n"
    ).encode()
    with tempfile.TemporaryDirectory(prefix="heed-imap-probe-") as temporary:
        test_dir = Path(temporary)
        database = test_dir / "mail.db"
        config = test_dir / "imap.json"
        config.write_text(
            json.dumps(
                {
                    "account_id": server.lower() + "-probe",
                    "host": "127.0.0.1",
                    "port": port,
                    "username": "heed",
                    "mailbox": folder,
                    "transport": "local_plaintext",
                }
            )
        )
        with imaplib.IMAP4("127.0.0.1", port) as client:
            client.login("heed", PASSWORD)
            assert client.create(folder)[0] == "OK"
        try:
            with imaplib.IMAP4("127.0.0.1", port) as client:
                client.login("heed", PASSWORD)
                assert client.append(folder, None, None, raw)[0] == "OK"
                assert client.select(folder)[0] == "OK"
                uid = client.uid("SEARCH", None, "ALL")[1][0].split()[0]
            initial = run_sync(database, config)
            repeat = run_sync(database, config)
            with imaplib.IMAP4("127.0.0.1", port) as client:
                client.login("heed", PASSWORD)
                client.select(folder)
                assert client.uid("STORE", uid, "+FLAGS", "(\\Seen)")[0] == "OK"
            flagged = run_sync(database, config)
            with imaplib.IMAP4("127.0.0.1", port) as client:
                client.login("heed", PASSWORD)
                client.select(folder)
                assert client.uid("STORE", uid, "+FLAGS", "(\\Deleted)")[0] == "OK"
                assert client.expunge()[0] == "OK"
            deleted = run_sync(database, config)
            with sqlite3.connect(database) as connection:
                active = connection.execute(
                    "SELECT count(*) FROM mailbox_entries WHERE active = 1"
                ).fetchone()[0]
            observed = (
                initial["inserted"],
                repeat["updated"],
                flagged["updated"],
                deleted["deactivated"],
                active,
            )
            assert observed == (1, 0, 1, 1, 0), (server, observed)
            return {
                "server": server,
                "inserted": observed[0],
                "repeat_updates": observed[1],
                "flag_updates": observed[2],
                "deactivated": observed[3],
                "active": active,
            }
        finally:
            with imaplib.IMAP4("127.0.0.1", port) as client:
                client.login("heed", PASSWORD)
                client.delete(folder)


if __name__ == "__main__":
    if not CORE.exists():
        raise SystemExit("Run `cargo build -p heed-core` first.")
    for name, imap_port in (("GreenMail", 3143), ("Dovecot", 3144)):
        print(json.dumps(exercise(name, imap_port)))
