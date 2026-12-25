#!/usr/bin/env python3
"""Offline Agent workflows against the actual core binary. No accounts or servers."""

import argparse
import json
import sqlite3
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CLI = ROOT / "scripts/heed-cli.py"
CONTRACT = json.loads((ROOT / "shared/agent-read.json").read_text())


def check_schema(value, schema):
    """Validate the JSON Schema subset used by this contract, without dependencies."""
    if "$ref" in schema:
        return check_schema(value, CONTRACT["$defs"][schema["$ref"].split("/")[-1]])
    if "anyOf" in schema:
        for choice in schema["anyOf"]:
            try:
                check_schema(value, choice)
                return
            except AssertionError:
                pass
        raise AssertionError((value, schema))
    if "const" in schema:
        assert type(value) is type(schema["const"]) and value == schema["const"], (value, schema)
    kind = schema.get("type")
    if kind == "object":
        assert isinstance(value, dict), value
        assert all(key in value for key in schema.get("required", [])), value
        if schema.get("additionalProperties") is False:
            assert not value.keys() - schema.get("properties", {}).keys(), value
        for key, item in value.items():
            if key in schema.get("properties", {}):
                check_schema(item, schema["properties"][key])
            elif isinstance(schema.get("additionalProperties"), dict):
                check_schema(item, schema["additionalProperties"])
    elif kind == "array":
        assert isinstance(value, list), value
        assert len(value) >= schema.get("minItems", 0), value
        assert len(value) <= schema.get("maxItems", len(value)), value
        for item in value:
            check_schema(item, schema["items"])
    elif kind == "string":
        assert isinstance(value, str), value
        assert len(value) >= schema.get("minLength", 0), value
        assert len(value.encode()) <= schema.get("x-maxUtf8Bytes", len(value.encode())), value
        if "pattern" in schema:
            import re

            assert re.search(schema["pattern"], value) is not None, value
        assert len(value) <= schema.get("maxLength", len(value)), value
    elif kind == "integer":
        assert type(value) is int, value
    elif kind == "number":
        assert type(value) in (int, float), value
    elif kind == "boolean":
        assert type(value) is bool, value
    elif kind == "null":
        assert value is None, value
    if "enum" in schema:
        assert value in schema["enum"], value
    if "minimum" in schema:
        assert value >= schema["minimum"], value
    if "maximum" in schema:
        assert value <= schema["maximum"], value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="heed-agent-") as temporary:
        folder = Path(temporary)
        database = folder / "mail.db"
        fixture = folder / "mail.json"

        def invoke(*command, name=None, error=None, db=True):
            result = subprocess.run(
                [
                    "python3",
                    str(CLI),
                    "--core",
                    str(args.core),
                    *(["--db", str(database)] if db else []),
                    *command,
                ],
                capture_output=True,
                text=True,
                timeout=30,
            )
            if error:
                assert result.returncode != 0 and result.stdout == "", result
                value = json.loads(result.stderr)
                check_schema(value, CONTRACT["$defs"]["Error"])
                assert value["error"]["code"] == error, value
            else:
                assert result.returncode == 0 and result.stderr == "", result
                value = json.loads(result.stdout)
                if name:
                    check_schema(value, CONTRACT["commands"][name]["outputSchema"])
            return value

        def sync(entries, account="work", mailbox="INBOX", epoch=9):
            fixture.write_text(
                json.dumps(
                    {
                        "account_id": account,
                        "mailbox": mailbox,
                        "uidvalidity": epoch,
                        "uidnext": 100,
                        "complete": True,
                        "entries": entries,
                    }
                )
            )
            result = subprocess.run(
                [str(args.core), "sync-fixture", str(database), str(fixture)],
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert result.returncode == 0, result.stderr

        discovery = invoke("commands", db=False)
        discovered_names = {entry["name"] for entry in discovery["commands"]}
        assert discovered_names == set(CONTRACT["commands"]) | {"message.batch-get"}
        for name in CONTRACT["commands"]:
            assert (
                invoke("schema", name, db=False)["inputSchema"]
                == CONTRACT["commands"][name]["inputSchema"]
            )
        assert not database.exists()
        invoke("message", "list", "--limit", "0", error="INVALID_ARGUMENT")
        invoke("message", "list", "--limit", "abc", error="INVALID_ARGUMENT")
        invoke("mail", "search", "--query", "x" * 257, error="INVALID_ARGUMENT")
        invoke("mail", "search", "--query", "中" * 100, error="INVALID_ARGUMENT")
        invoke("message", "list", "--fields", "typo", error="INVALID_ARGUMENT")
        invoke("message", "list", error="PROFILE_NOT_FOUND")
        assert not database.exists()

        body = "请确认验收🙂\n" + "delivery deadline " * 350 + "TAIL"
        entries = [
            {
                "uid": 1,
                "internal_date": 100,
                "sender": "Ada <ada@example.test>",
                "subject": "Acceptance deadline",
                "flags": [],
                "body": body,
            },
            {
                "uid": 2,
                "internal_date": 200,
                "sender": "Bob <bob@example.test>",
                "subject": "Other report",
                "flags": ["\\Seen"],
                "body": "Other information " * 350 + "The acceptance is attached.",
            },
            {
                "uid": 3,
                "internal_date": 300,
                "sender": "Ada <ada@example.test>",
                "subject": "Missing body",
                "flags": [],
            },
            {
                "uid": 4,
                "internal_date": 400,
                "sender": "Bot <bot@example.test>",
                "subject": "Identifiers",
                "flags": [],
                "body": "Build AB-12 C++ ready; OR is a literal term.",
            },
        ]
        sync(entries)
        policy = invoke("index", "background-status", name="index.background-status")
        assert policy["mode"] == "running" and not policy["automatic_processing"]
        policy = invoke("index", "background", "paused", name="index.background")
        assert policy["mode"] == "paused" and policy["explicit_runs_allowed"]
        assert (
            invoke("index", "background-status", name="index.background-status")["mode"] == "paused"
        )
        invoke("index", "background", "invalid", error="INVALID_ARGUMENT")
        assert (
            invoke("index", "background", "running", name="index.background")["mode"] == "running"
        )
        sync([{**entries[0], "uid": 1}], account="personal", mailbox="Archive")
        status = invoke("index", "status", "--account-id", "work", name="index.status")
        assert (status["messages"], status["bodies_indexed"], status["bodies_missing"]) == (
            4,
            3,
            1,
        ), status
        assert status["remote_completeness"] == "unknown" and not status["attachments_indexed"]
        listing = invoke(
            "message", "list", "--account-id", "work", "--limit", "2", name="message.list"
        )
        next_page = invoke(
            "message",
            "list",
            "--account-id",
            "work",
            "--limit",
            "1",
            "--cursor",
            listing["page"]["next_cursor"],
            name="message.list",
        )
        assert len({item["id"] for item in listing["items"] + next_page["items"]}) == 3
        invoke(
            "message",
            "list",
            "--account-id",
            "personal",
            "--cursor",
            listing["page"]["next_cursor"],
            error="INVALID_ARGUMENT",
        )
        hits = invoke(
            "mail",
            "search",
            "--query",
            "acceptance",
            "--account-id",
            "work",
            "--limit",
            "1",
            name="mail.search",
        )
        assert hits["items"][0]["subject"] == "Acceptance deadline", hits
        ident = hits["items"][0]["id"]
        invoke(
            "analysis",
            "request",
            "00000000-0000-4000-8000-000000000001",
            ident,
            error="MODEL_UNAVAILABLE",
        )
        preview = invoke("storage", "preview", name="storage.preview")
        assert preview["sources"] == 0 and not preview["disk_space_reclaimed"]
        applied = invoke("storage", "apply", preview["preview_token"], name="storage.apply")
        assert applied["sources"] == 0
        second = invoke(
            "mail",
            "search",
            "--query",
            "acceptance",
            "--account-id",
            "work",
            "--cursor",
            hits["page"]["next_cursor"],
            name="mail.search",
        )
        assert second["items"][0]["subject"] == "Other report"
        assert second["items"][0]["match"]["field"] == "body"
        chinese = invoke(
            "mail",
            "search",
            "--query",
            "验收",
            "--mode",
            "substring",
            "--account-id",
            "work",
            name="mail.search",
        )
        assert chinese["items"][0]["id"] == ident
        assert (
            invoke("mail", "search", "--query", "AB-12", name="mail.search")["items"][0]["subject"]
            == "Identifiers"
        )
        assert (
            invoke("mail", "search", "--query", "OR", name="mail.search")["items"][0]["subject"]
            == "Identifiers"
        )
        assert invoke("mail", "search", "--query", '"', name="mail.search")["items"] == []
        assert invoke("mail", "search", "--query", "nonexistent", name="mail.search")["items"] == []
        filtered = invoke(
            "message",
            "list",
            "--account-id",
            "work",
            "--mailbox",
            "INBOX",
            "--sender",
            "ada@",
            "--since",
            "200",
            "--before",
            "400",
            "--unread",
            name="message.list",
        )
        assert [item["subject"] for item in filtered["items"]] == ["Missing body"]
        metadata = invoke("message", "get", ident, "--view", "metadata", name="message.get")
        assert "body" not in metadata["message"]
        overview = invoke("message", "get", ident, name="message.get")
        assert len(overview["message"]["body"]["text"]) == 240
        result, offset, collected = None, 0, ""
        while True:
            result = invoke(
                "message",
                "get",
                ident,
                "--view",
                "text",
                "--max-chars",
                "700",
                "--offset",
                str(offset),
                name="message.get",
            )
            chunk = result["message"]["body"]
            collected += chunk["text"]
            assert chunk["locator"]["start"] == offset
            offset = chunk["next_offset"]
            if offset is None:
                break
        assert collected == body
        version = chunk["version"]
        legacy = invoke("read", ident)
        assert len(legacy["body"]) == 4000 and legacy["body_page"]["next_offset"] == 4000
        assert (
            invoke(
                "read", ident, "--offset", "4000", "--max-chars", "7", "--if-version", str(version)
            )["body"]
            == body[4000:4007]
        )
        invoke(
            "message",
            "get",
            ident,
            "--view",
            "text",
            "--if-version",
            "999",
            error="CONTENT_CHANGED",
        )
        projected = invoke("message", "get", ident, "--fields", "subject", name="message.get")
        assert "body" not in projected["message"] and projected["message"]["id"] == ident
        invoke("message", "get", "missing", error="NOT_FOUND")
        invoke("message", "get", ident, "--offset", "1", error="INVALID_ARGUMENT")
        invoke("message", "get", ident, "--max-chars", "32001", error="INVALID_ARGUMENT")
        missing_id = filtered["items"][0]["id"]
        missing = invoke("message", "get", missing_id, "--view", "text", name="message.get")
        assert missing["message"]["body"]["text"] is None
        invoke(
            "message",
            "get",
            missing_id,
            "--view",
            "text",
            "--format",
            "text",
            error="BODY_NOT_CACHED",
        )
        # Core validation also applies when bypassing the CLI schema adapter.
        invoke("rpc", "search_local", '{"limit":0}', error="INVALID_ARGUMENT")
        invoke("rpc", "search_local", '{"unexpected":true}', error="INVALID_ARGUMENT")
        invoke(
            "rpc",
            "read_message",
            json.dumps({"id": ident, "view": "raw"}),
            error="INVALID_ARGUMENT",
        )
        invoke("rpc", "get_index_status", '{"unexpected":true}', error="INVALID_ARGUMENT")
        plain = subprocess.run(
            [
                "python3",
                str(CLI),
                "--core",
                str(args.core),
                "--db",
                str(database),
                "message",
                "get",
                ident,
                "--view",
                "text",
                "--max-chars",
                "7",
                "--format",
                "text",
            ],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert plain.returncode == 0 and plain.stdout == body[:7] and not plain.stderr
        # A held desktop/core profile gives a recoverable error, never an empty result.
        owner = subprocess.Popen(
            [str(args.core), "serve", str(database)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            import struct

            hello = json.dumps(
                {"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {}}
            ).encode()
            owner.stdin.write(struct.pack(">I", len(hello)) + hello)
            owner.stdin.flush()
            size = struct.unpack(">I", owner.stdout.read(4))[0]
            assert "result" in json.loads(owner.stdout.read(size))
            invoke("message", "list", error="PROFILE_IN_USE")
        finally:
            owner.communicate(timeout=10)
        with sqlite3.connect(database) as connection:
            assert connection.execute("SELECT count(*) FROM interaction_events").fetchone()[0] == 0
            assert connection.execute("SELECT count(*) FROM operation_outbox").fetchone()[0] == 0
            assert (
                connection.execute(
                    "SELECT flags FROM mailbox_entries WHERE id=?", (ident,)
                ).fetchone()[0]
                == "[]"
            )
        # Observation events do not invalidate search pagination.
        for kind in ["shown", "opened"]:
            invoke("rpc", "record_interaction", json.dumps({"entry_id": ident, "kind": kind}))
        assert invoke(
            "mail",
            "search",
            "--query",
            "acceptance",
            "--account-id",
            "work",
            "--cursor",
            hits["page"]["next_cursor"],
            name="mail.search",
        )["items"]
        # Pending Seen filters and revision invalidation, without network.
        invoke("seen", ident, "--command-id", "agent-seen")
        unread = invoke("message", "list", "--account-id", "work", "--unread", name="message.list")
        assert ident not in [item["id"] for item in unread["items"]]
        invoke(
            "mail",
            "search",
            "--query",
            "acceptance",
            "--account-id",
            "work",
            "--cursor",
            hits["page"]["next_cursor"],
            error="CURSOR_STALE",
        )
        # The existing external-content index tracks body changes and deactivations.
        entries[0]["body"] = "Replacement needle"
        sync(entries[:2])
        assert (
            invoke(
                "mail", "search", "--query", "needle", "--account-id", "work", name="mail.search"
            )["items"][0]["id"]
            == ident
        )
        assert (
            invoke(
                "mail", "search", "--query", "AB-12", "--account-id", "work", name="mail.search"
            )["items"]
            == []
        )
        assert len(invoke("list")["items"]) == 3  # Legacy shape still available.
        assert invoke("read", ident)["body"] == "Replacement needle"
        invoke(
            "message",
            "get",
            ident,
            "--view",
            "text",
            "--offset",
            "10",
            "--if-version",
            str(version),
            error="CONTENT_CHANGED",
        )
        assert invoke("search", "needle")[0]["id"] == ident
        # Real binary with a 5 MiB body: bounded legacy read and exact final chunk.
        large = "🙂" + "x" * (5 * 1024 * 1024) + "END"
        with sqlite3.connect(database) as connection:
            connection.execute("UPDATE mailbox_entries SET body=? WHERE id=?", (large, ident))
        first = invoke("read", ident)
        assert len(first["body"]) == 4000 and first["body_page"]["total_chars"] == len(large)
        assert first["body_page"]["truncated"]
        last = invoke(
            "message",
            "get",
            ident,
            "--view",
            "text",
            "--offset",
            str(len(large) - 3),
            "--if-version",
            str(first["body_page"]["version"]),
            name="message.get",
        )
        assert last["message"]["body"]["text"] == "END" and not last["message"]["body"]["truncated"]
        with sqlite3.connect(database) as connection:
            connection.execute(
                "UPDATE mailbox_entries SET subject=? WHERE id=?", ("x" * (5 * 1024 * 1024), ident)
            )
        invoke("read", ident, error="RESPONSE_TOO_LARGE")
        print(
            json.dumps(
                {
                    "agent_workflow": "passed",
                    "schema_contracts": "passed",
                    "offline": True,
                    "unicode_chunking": "passed",
                    "ranking_and_filters": "passed",
                    "stale_cursor": "passed",
                    "reads_preserve_seen_and_events": True,
                    "legacy_compatibility": "passed",
                }
            )
        )


if __name__ == "__main__":
    main()
