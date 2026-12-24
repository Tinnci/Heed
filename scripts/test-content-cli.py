#!/usr/bin/env python3
"""Offline MIME cache -> durable parser -> bounded Agent reads, actual core/CLI."""

import argparse
import base64
import json
import os
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
checks = load_script("agent_checks", ROOT / "scripts/test-agent-cli.py")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--core", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="heed-content-cli-") as temporary:
        folder = Path(temporary)
        database = folder / "mail.db"
        fixture = folder / "fixture.json"
        fixture.write_text(
            json.dumps(
                {
                    "account_id": "test",
                    "mailbox": "INBOX",
                    "uidvalidity": 9,
                    "uidnext": 4,
                    "complete": True,
                    "entries": [
                        dict(
                            uid=uid,
                            internal_date=uid,
                            sender="test@example.test",
                            subject="MIME",
                            flags=[],
                        )
                        for uid in (1, 2, 3)
                    ],
                }
            )
        )

        def core(*command):
            result = subprocess.run(
                [str(args.core), *map(str, command)], capture_output=True, text=True, timeout=30
            )
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout)

        def cli(name, *params, error=None, shared=False):
            environment = {**os.environ, "HEED_OWNER_IDLE_SECONDS": "1"}
            result = subprocess.run(
                [
                    "python3",
                    str(ROOT / "scripts/heed-cli.py"),
                    "--core",
                    str(args.core),
                    "--db",
                    str(database),
                    *(["--shared-core"] if shared else []),
                    *name.split("."),
                    *map(str, params),
                ],
                capture_output=True,
                text=True,
                timeout=30,
                env=environment,
            )
            if error:
                assert result.returncode != 0 and not result.stdout, result
                value = json.loads(result.stderr)
                checks.check_schema(value, checks.CONTRACT["$defs"]["Error"])
                assert value["error"]["code"] == error, value
            else:
                assert result.returncode == 0 and not result.stderr, result
                value = json.loads(result.stdout)
                checks.check_schema(value, checks.CONTRACT["commands"][name]["outputSchema"])
            return value

        core("sync-fixture", database, fixture)
        entries = cli("message.list")["items"]
        entry, second, legacy = [e["id"] for e in entries]
        assert not cli("message.content", entry)["raw_cached"]
        mime = folder / "source.eml"
        mime.write_bytes(
            b"MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nbody needle\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=../../notes.txt\r\nContent-Transfer-Encoding: base64\r\n\r\n5L2g5aW98J+Zgg==\r\n--x--\r\n"
        )
        core("cache-mime", database, entry, mime)
        core("cache-mime", database, second, mime)
        assert cli("index.jobs")["items"][0]["status"] == "queued"
        assert cli("index.build", "--limit", 1) == dict(
            processed=1, succeeded=1, failed=0, obsolete=0, budget_exhausted=False
        )
        assert cli("index.build")["processed"] == 0
        manifest = cli("message.content", entry)
        assert manifest["parser_version"] == 2 and manifest["raw_cached"]
        version = manifest["source_version"]
        document = next(d for d in manifest["documents"] if d["kind"] == "attachment_text")
        chunk = cli(
            "document.get", entry, document["id"], "--max-chars", 2, "--if-source-version", version
        )
        assert chunk["text"] == "你好" and chunk["next_offset"] == 2
        assert (
            cli(
                "document.get", entry, document["id"], "--offset", 2, "--if-source-version", version
            )["text"]
            == "🙂"
        )
        attachment = manifest["attachments"][0]
        chunks = [cli("attachment.get", entry, attachment["id"], "--max-bytes", 3)]
        while chunks[-1]["next_offset"] is not None:
            chunks.append(
                cli(
                    "attachment.get",
                    entry,
                    attachment["id"],
                    "--offset",
                    chunks[-1]["next_offset"],
                    "--max-bytes",
                    3,
                    "--if-source-version",
                    version,
                )
            )
        assert b"".join(base64.b64decode(c["data"]) for c in chunks) == "你好🙂".encode()
        assert cli("mail.search", "--query", "needle")["items"]
        content = cli("document.search", "--query", "你好", "--mode", "substring", "--limit", 1)
        assert content["items"][0]["kind"] == "attachment_text"
        hit = content["items"][0]
        located = cli(
            "document.get",
            hit["entry_id"],
            hit["document_id"],
            "--offset",
            hit["locator"]["start"],
            "--max-chars",
            hit["locator"]["end"] - hit["locator"]["start"],
            "--if-source-version",
            hit["source_version"],
        )
        assert "你好" in located["text"] and located["part_key"] == hit["part_key"]
        assert cli(
            "document.search",
            "--query",
            "你好",
            "--mode",
            "substring",
            "--cursor",
            content["page"]["next_cursor"],
        )["items"]
        cli(
            "mail.search",
            "--query",
            "你好",
            "--mode",
            "substring",
            "--cursor",
            content["page"]["next_cursor"],
            error="INVALID_ARGUMENT",
        )
        assert cli("index.status")["content"]["parsed_sources"] == 1
        assert all("\\Seen" not in e["flags"] for e in cli("message.list")["items"])
        assert not core("ingest-mime", database, entry, mime)["changed"]
        mime.write_bytes(b"Content-Type: text/plain\r\n\r\nreplacement")
        core("ingest-mime", database, entry, mime)
        cli(
            "document.search",
            "--query",
            "你好",
            "--mode",
            "substring",
            "--cursor",
            content["page"]["next_cursor"],
            error="CURSOR_STALE",
        )
        cli(
            "document.get",
            entry,
            document["id"],
            "--if-source-version",
            version,
            error="CONTENT_CHANGED",
        )
        cli("attachment.get", entry, attachment["id"], error="NOT_FOUND")
        mime.write_bytes(b"")
        core("cache-mime", database, entry, mime)
        assert cli("index.build")["failed"] == 1
        assert any(j["last_error"] == "PARSE_FAILED" for j in cli("index.jobs")["items"])
        job = next(j for j in cli("index.jobs")["items"] if j["last_error"] == "PARSE_FAILED")
        assert cli("index.retry", job["id"])["queued"]
        assert not cli("index.retry", job["id"])["changed"]
        assert cli("index.build")["failed"] == 1
        assert cli("message.content", entry)["raw_cached"]
        # A real pre-v9 database: retain only v8 tables, raw rows and durable side-effect states.
        with sqlite3.connect(database) as db:
            db.execute("CREATE TEMP TABLE saved_raw AS SELECT * FROM message_content")
            db.execute("DROP VIEW message_content")
            db.execute(
                "CREATE TABLE message_content(entry_id TEXT PRIMARY KEY REFERENCES mailbox_entries(id),raw_mime BLOB NOT NULL,fetched_at INTEGER NOT NULL)"
            )
            db.execute("INSERT INTO message_content SELECT * FROM saved_raw")
            db.execute(
                "UPDATE message_content SET raw_mime=(SELECT raw_mime FROM message_content WHERE entry_id=?) WHERE entry_id=?",
                (second, entry),
            )
            # Legacy oversized raw MIME is preserved and rejected without materializing it in a job claim.
            db.execute("INSERT INTO message_content VALUES(?,zeroblob(26214401),999)", (legacy,))
            db.execute(
                "INSERT INTO operation_outbox(id,command_id,entry_id,desired_state,status,created_at) VALUES('intent-id','intent-command',?,'seen','outcome_unknown',1)",
                (second,),
            )
            db.execute(
                "INSERT INTO submissions(id,mime_sha256,message_id,status,sent_copy_status) VALUES('submission-id','hash','rfc-id','outcome_unknown','not_started')"
            )
            db.execute(
                "INSERT INTO interaction_events(occurred_at,entry_id,kind) VALUES(1,?,'priority_up')",
                (second,),
            )
            for (trigger,) in db.execute(
                "SELECT name FROM sqlite_master WHERE type='trigger' AND name LIKE 'source_%'"
            ).fetchall():
                db.execute('DROP TRIGGER "' + trigger + '"')
            for table in (
                "index_jobs",
                "chunks_fts",
                "content_chunks",
                "documents",
                "attachments",
                "attachment_blobs",
                "mime_parts",
                "entry_sources",
                "source_versions",
                "mime_sources",
                "content_index_state",
            ):
                db.execute("DROP TABLE " + table)
            db.execute("DROP TABLE seen_execution_attempts")
            db.execute("DROP TABLE seen_execution_accounts")
            db.execute("DROP INDEX IF EXISTS outbox_active_entry_idx")
            db.execute("DROP INDEX operation_entry_order")
            db.execute("DROP TRIGGER operation_queue_order")
            db.execute("DROP INDEX operation_queue_sequence")
            db.execute("ALTER TABLE operation_outbox DROP COLUMN queue_sequence")
            db.execute("PRAGMA user_version=8")
            before = db.execute(
                "SELECT id,mailbox_id,uidvalidity,uid,body FROM mailbox_entries ORDER BY id"
            ).fetchall()
        migrated = cli("message.content", second)
        assert migrated["raw_cached"] and migrated["parser_version"] == 0
        assert cli("index.jobs")["items"]
        with sqlite3.connect(database) as db:
            assert db.execute("PRAGMA user_version").fetchone()[0] == 19
            assert (
                db.execute(
                    "SELECT id,mailbox_id,uidvalidity,uid,body FROM mailbox_entries ORDER BY id"
                ).fetchall()
                == before
            )
            assert (
                db.execute(
                    "SELECT type FROM sqlite_master WHERE name='message_content'"
                ).fetchone()[0]
                == "view"
            )
            assert db.execute("SELECT count(*) FROM mime_sources").fetchone()[0] == 2
            assert db.execute("SELECT count(*) FROM entry_sources").fetchone()[0] == 3
            assert (
                db.execute("SELECT status FROM operation_outbox WHERE id='intent-id'").fetchone()[0]
                == "outcome_unknown"
            )
            assert (
                db.execute("SELECT status FROM submissions WHERE id='submission-id'").fetchone()[0]
                == "outcome_unknown"
            )
            assert db.execute("SELECT kind FROM interaction_events").fetchone()[0] == "priority_up"
        if os.name == "posix":
            # Shared owner schedules queued work; clients can inspect status without taking its profile lock.
            cli("message.content", second, shared=True)
            deadline = time.monotonic() + 10
            while True:
                manifest = cli("message.content", second, shared=True)
                if manifest["parser_version"] == 2:
                    break
                assert time.monotonic() < deadline
                time.sleep(0.1)
            assert (
                cli("document.get", second, manifest["documents"][0]["id"], shared=True)[
                    "source_trust"
                ]
                == "untrusted"
            )
            while True:
                jobs = cli("index.jobs", shared=True)["items"]
                if all(j["status"] in ("succeeded", "failed") for j in jobs):
                    break
                assert time.monotonic() < deadline
                time.sleep(0.1)
            assert any(
                j["status"] == "failed" and j["last_error"] == "CONTENT_TOO_LARGE" for j in jobs
            )
            time.sleep(1.3)
        else:
            assert cli("index.build", "--limit", 100)["failed"] == 1
        assert not folder.joinpath("notes.txt").exists()
    print("content CLI: cache, migration, durable jobs, shared owner and versioned reads passed")


if __name__ == "__main__":
    main()
