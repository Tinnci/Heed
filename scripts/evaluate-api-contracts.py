#!/usr/bin/env python3
"""Architecture-based API checks: synthetic profiles/peers, no real mailbox or sends.

Runs the shared CLI/desktop reply corpus on the CLI boundary, exercises all
published method parsers on the real core, and checks source-bound content reads.
The desktop runs this same corpus in its Rust tests; this is not native GUI QA.
"""

import argparse
import hashlib
import importlib.util
import io
import json
import sqlite3
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


cli = load("vet_cli", "scripts/heed-cli.py")
checks = load("vet_schema", "scripts/test-agent-cli.py")
protocol = json.loads((ROOT / "shared/core-protocol.json").read_text())
agent = json.loads((ROOT / "shared/agent-read.json").read_text())
corpus = json.loads((ROOT / "shared/rpc-reply-cases.json").read_text())


class Peer:
    """In-memory framed transport: tests client invalidation without real I/O."""

    def __init__(self, wire):
        self.stdin, self.stdout, self.stderr = io.BytesIO(), io.BytesIO(wire), io.BytesIO()
        self.returncode = None

    def kill(self):
        self.returncode = -9

    def poll(self):
        return self.returncode

    def wait(self, timeout=None):
        self.returncode = self.returncode or 0


def framed(value):
    data = json.dumps(value).encode()
    return struct.pack(">I", len(data)) + data


def client(peer):
    c = cli.Core.__new__(cli.Core)
    c.process, c.sequence, c.failed = peer, corpus["id"] - 1, False
    return c


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    core = args.core.resolve()
    initial_core_hash = hashlib.sha256(core.read_bytes()).hexdigest()
    observed = []
    for case in corpus["cases"]:
        c = client(Peer(framed(case["reply"])))
        try:
            result = c.call("hello")
            assert case["expected"] == "result" and result == case["result"], case["name"]
        except cli.CoreError as error:
            if case["expected"] == "protocol":
                assert error.code == "CORE_TRANSPORT_FAILED" and error.retryable is False, case[
                    "name"
                ]
                assert c.failed and c.process.returncode == -9, case["name"]
                previous = c.process.stdin.getvalue()
                try:
                    c.call("set_seen", {})
                    raise AssertionError("invalid connection reused")
                except cli.CoreError as again:
                    assert again.code == "CORE_TRANSPORT_FAILED"
                assert c.process.stdin.getvalue() == previous
            else:
                assert case["expected"] == "application", case["name"]
                assert error.code == case["code"] and error.retryable == case["retryable"]
                assert not c.failed  # A business rejection does not poison the stream.
        c.close()
        observed.append("reply:" + case["name"])

    for name, wire in [
        ("zero", b"\0\0\0\0"),
        ("oversized", struct.pack(">I", cli.MAX_FRAME + 1)),
        ("short-header", b"\0"),
        ("short-body", struct.pack(">I", 5) + b"{}"),
        ("invalid-json", struct.pack(">I", 1) + b"{"),
        ("nonfinite-json", framed({"jsonrpc": "2.0", "id": 7, "result": float("nan")})),
    ]:
        c = client(Peer(wire))
        try:
            c.call("hello")
            raise AssertionError(name)
        except cli.CoreError as error:
            assert error.code == "CORE_TRANSPORT_FAILED" and not error.retryable
            assert c.failed
        c.close()
        observed.append("frame:" + name)

    for params in [[], False, {"x": float("nan")}, {"x": "x" * cli.MAX_FRAME}]:
        c = client(Peer(b""))
        try:
            c.call("hello", params)
            raise AssertionError("invalid request accepted")
        except cli.CoreError as error:
            assert error.code == "INVALID_ARGUMENT" and not c.failed
            assert c.process.stdin.getvalue() == b""
        c.close()
    observed.append("request:reject-before-write")

    class BrokenInput(io.BytesIO):
        def write(self, data):
            raise BrokenPipeError("synthetic write failure")

        def close(self):
            super().close()
            raise BrokenPipeError("synthetic cleanup failure")

    c = client(Peer(b""))
    c.process.stdin = BrokenInput()
    try:
        c.call("hello")
        raise AssertionError("broken input accepted")
    except cli.CoreError as error:
        assert error.code == "CORE_TRANSPORT_FAILED"
    c.close()  # Cleanup cannot replace the structured transport error.
    observed.append("transport:broken-write-and-cleanup")
    assert cli.response_timeout("run_index_jobs") == 90
    assert cli.response_timeout("search_content") == 90
    assert cli.response_timeout("backup_database") == 90
    assert cli.response_timeout("run_analysis_jobs") == 150
    assert cli.response_timeout("configure_analysis_model") == 150
    assert cli.response_timeout("get_message") == 30
    observed.append("timeout:worker-budget-compatible")

    methods = {m["name"]: m for m in protocol["methods"]}
    assert len(methods) == len(protocol["methods"])
    assert all(c["rpc_method"] in methods for c in agent["commands"].values())
    observed.append("registry:unique-and-agent-routes-resolve")

    with tempfile.TemporaryDirectory(prefix="heed-api-vet-") as tmp:
        folder = Path(tmp)
        db, fixture = folder / "mail.db", folder / "fixture.json"
        # Exercise the real CLI entry point, including its finally/close path.
        fake = folder / "synthetic-core"
        for name in (
            ["array", "wrong-version", "string-retry", "both-payloads"]
            if sys.platform != "win32"
            else []
        ):
            reply = next(case["reply"] for case in corpus["cases"] if case["name"] == name)
            if isinstance(reply, dict):
                reply = {**reply, "id": 2}
            fake.write_text(f"""#!{sys.executable}
import json, struct, sys
for n in range(2):
    size = struct.unpack('>I', sys.stdin.buffer.read(4))[0]
    request = json.loads(sys.stdin.buffer.read(size))
    reply = {{'jsonrpc':'2.0', 'id':request['id'], 'result':{{'protocol_version':1,'schema_version':11}}}} if n == 0 else json.loads({json.dumps(reply)!r})
    data = json.dumps(reply).encode()
    sys.stdout.buffer.write(struct.pack('>I', len(data)) + data)
    sys.stdout.buffer.flush()
""")
            fake.chmod(0o700)
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/heed-cli.py"),
                    "--core",
                    str(fake),
                    "--db",
                    str(db),
                    "rpc",
                    "list_messages",
                ],
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert result.returncode == 1 and not result.stdout, (name, result)
            failure = json.loads(result.stderr)["error"]
            assert failure["code"] == "CORE_TRANSPORT_FAILED" and failure["retryable"] is False
            observed.append("cli-process:" + name)
        for account in ["a", "b"]:
            fixture.write_text(
                json.dumps(
                    dict(
                        account_id=account,
                        mailbox="INBOX",
                        uidvalidity=1,
                        uidnext=2,
                        complete=True,
                        entries=[
                            dict(
                                uid=1,
                                internal_date=1,
                                sender="fixture@example.test",
                                subject=account,
                            )
                        ],
                    )
                )
            )
            subprocess.run(
                [str(core), "sync-fixture", str(db), str(fixture)],
                check=True,
                capture_output=True,
                timeout=10,
            )
        c = cli.Core(core, db, None)
        entries = {e["account_id"]: e["id"] for e in c.call("search_local")["items"]}
        hello = c.call("hello")
        expected = {
            m["name"] for m in methods.values() if m["name"] != "hello" and not m["requires_online"]
        }
        assert set(hello["capabilities"]) == expected
        assert not {"extract_pdf", "cancel_index_job"} & expected
        observed.append("capability:offline-endpoints-and-no-unimplemented-features")
        for method, params in [
            ("hello", {}),
            ("get_message", {"id": entries["a"]}),
            ("list_messages", {}),
            ("get_runtime_status", {}),
            ("cancel_index_jobs", {}),
            ("get_background_indexing", {}),
            ("set_background_indexing", {"mode": "paused"}),
            ("get_analysis_status", {}),
        ]:
            checks.check_schema(c.call(method, params), methods[method]["outputSchema"])
            observed.append("core-output:" + method)
        for method in methods:
            try:
                c.call(method, {"unexpected": True})
                raise AssertionError(("unknown field accepted", method))
            except cli.CoreError as error:
                # fetch_body intentionally checks online availability first.
                expected_code = "ONLINE_REQUIRED" if method == "fetch_body" else "INVALID_ARGUMENT"
                assert error.code == expected_code and error.retryable is False, (
                    method,
                    error.code,
                )
            observed.append("params:" + method)
        for method in ["sync_now", "cancel_remote_work", "fetch_body"]:
            try:
                c.call(method, {"id": entries["a"]} if method == "fetch_body" else {})
                raise AssertionError(method)
            except cli.CoreError as error:
                assert error.code == "ONLINE_REQUIRED"
            observed.append("offline:" + method)
        for method, params, code in [
            (
                "analyze_message",
                {"request_id": "00000000-0000-4000-8000-000000000001", "entry_id": entries["a"]},
                "MODEL_UNAVAILABLE",
            ),
            ("get_analysis_job", {"job_id": "00000000-0000-4000-8000-000000000001"}, "NOT_FOUND"),
            (
                "read_analysis_result",
                {"job_id": "00000000-0000-4000-8000-000000000001"},
                "NOT_FOUND",
            ),
            ("run_analysis_jobs", {}, "MODEL_UNAVAILABLE"),
        ]:
            try:
                c.call(method, params)
                raise AssertionError("missing analysis state accepted")
            except cli.CoreError as error:
                assert error.code == code, (method, error.code)
        observed.append("analysis:missing-model-and-job-explicit-errors")
        c.close()
        for account, entry in entries.items():
            mime = folder / "source.eml"
            mime.write_bytes(
                (
                    "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n"
                    "--x\r\nContent-Type: text/plain\r\n\r\nbody\r\n"
                    "--x\r\nContent-Type: text/plain; charset=utf-8\r\n"
                    "Content-Disposition: attachment; filename=../../note.txt\r\n\r\n"
                    f"private-{account} 你好🙂\r\n--x--\r\n"
                ).encode()
            )
            subprocess.run(
                [str(core), "ingest-mime", str(db), entry, str(mime)],
                check=True,
                capture_output=True,
                timeout=30,
            )
        c = cli.Core(core, db, None)
        manifests = {a: c.call("get_content_manifest", {"entry_id": e}) for a, e in entries.items()}
        for method, key, manifest_key in [
            ("read_document", "id", "documents"),
            ("read_attachment", "id", "attachments"),
        ]:
            foreign = manifests["b"][manifest_key][0]["id"]
            try:
                c.call(method, {"entry_id": entries["a"], key: foreign})
                raise AssertionError("foreign artifact accepted")
            except cli.CoreError as error:
                assert error.code == "NOT_FOUND", (method, error.code)
            observed.append("source-association:" + method)
        hits = c.call(
            "search_content", {"query": "private-a", "mode": "substring", "account_id": "a"}
        )
        assert hits["items"] and all(h["account_id"] == "a" for h in hits["items"])
        assert (
            c.call(
                "search_content", {"query": "private-b", "mode": "substring", "account_id": "a"}
            )["items"]
            == []
        )
        observed.append("source-association:account-filter")
        for item in hits["items"]:
            locator = item["locator"]
            doc = c.call(
                "read_document",
                {
                    "entry_id": item["entry_id"],
                    "id": item["document_id"],
                    "offset": locator["start"],
                    "max_chars": locator["end"] - locator["start"],
                    "if_source_version": item["source_version"],
                },
            )
            assert "private-a" in doc["text"]
            checks.check_schema(doc, agent["commands"]["document.get"]["outputSchema"])
        observed.append("evidence:locator-roundtrip-and-schema")
        selected_attachment = manifests["a"]["attachments"][0]["id"]
        packet = c.call(
            "get_message_evidence",
            {
                "entry_id": entries["a"],
                "include_body": False,
                "attachment_ids": [selected_attachment],
                "if_source_version": manifests["a"]["source_version"],
                "max_chars": 8000,
            },
        )
        checks.check_schema(packet, agent["commands"]["evidence.get"]["outputSchema"])
        assert packet["passages"] and all(p["kind"] != "body" for p in packet["passages"])
        assert packet["coverage"]["remote_completeness"] == "unknown"
        for passage in packet["passages"]:
            locator = passage["locator"]
            read = c.call(
                "read_document",
                {
                    "entry_id": entries["a"],
                    "id": passage["document_id"],
                    "offset": locator["start"],
                    "max_chars": locator["end"] - locator["start"],
                    "if_source_version": packet["source_version"],
                },
            )
            assert passage["text"] == read["text"]
            assert hashlib.sha256(read["text"].encode()).hexdigest() == passage["text_sha256"]
        repeated = c.call(
            "get_message_evidence",
            {
                "entry_id": entries["a"],
                "include_body": False,
                "attachment_ids": [selected_attachment],
                "if_source_version": manifests["a"]["source_version"],
                "max_chars": 8000,
            },
        )
        assert repeated == packet
        observed.append("evidence:bounded-packet-deterministic-roundtrip")
        for params, code in [
            (
                {
                    "entry_id": entries["a"],
                    "attachment_ids": [manifests["b"]["attachments"][0]["id"]],
                },
                "NOT_FOUND",
            ),
            ({"entry_id": entries["a"], "max_passages": 17}, "INVALID_ARGUMENT"),
            ({"entry_id": entries["a"], "if_source_version": 999}, "CONTENT_CHANGED"),
        ]:
            try:
                c.call("get_message_evidence", params)
                raise AssertionError("invalid evidence scope accepted")
            except cli.CoreError as error:
                assert error.code == code, error.code
        observed.append("evidence:scope-budget-version-refusals")
        preview = c.call("preview_storage_cleanup", {})
        checks.check_schema(preview, agent["commands"]["storage.preview"]["outputSchema"])
        assert preview["sources"] == 0 and not preview["disk_space_reclaimed"]
        applied = c.call("apply_storage_cleanup", {"preview_token": preview["preview_token"]})
        checks.check_schema(applied, agent["commands"]["storage.apply"]["outputSchema"])
        assert applied["sources"] == 0 and not applied["disk_space_reclaimed"]
        observed.append("storage:referenced-source-preview-and-apply-preserve-data")
        semantic = c.call("get_semantic_status")
        try:
            c.call("search_content", {"query": "test", "mode": "semantic"})
            raise AssertionError("unconfigured model accepted")
        except cli.CoreError as error:
            assert error.code == "MODEL_UNAVAILABLE"
        observed.append("capability:semantic-endpoint-is-not-model-availability")
        c.close()
        with sqlite3.connect(db) as conn:
            for table in ["operation_outbox", "submissions", "interaction_events"]:
                assert conn.execute(f"SELECT count(*) FROM {table}").fetchone()[0] == 0
        assert not (folder / "note.txt").exists()
        observed.append("side-effects:no-mail-intents-events-or-filename-write")

    assert hashlib.sha256(core.read_bytes()).hexdigest() == initial_core_hash, (
        "core binary changed during evaluation"
    )
    mapped = {c["rpc_method"] for c in agent["commands"].values()}
    report = dict(
        passed=True,
        core_sha256=initial_core_hash,
        contract_sha256=hashlib.sha256(
            (ROOT / "shared/core-protocol.json").read_bytes()
        ).hexdigest(),
        reply_corpus_sha256=hashlib.sha256(
            (ROOT / "shared/rpc-reply-cases.json").read_bytes()
        ).hexdigest(),
        checks=observed,
        check_count=len(observed),
        method_count=len(methods),
        agent_command_count=len(agent["commands"]),
        desktop_method_count=sum(m["desktop"] for m in methods.values()),
        schemas_missing_at_registry=[
            m["name"] for m in methods.values() if not {"inputSchema", "outputSchema"} <= m.keys()
        ],
        methods_without_full_schema_owner=[
            m["name"]
            for m in methods.values()
            if not {"inputSchema", "outputSchema"} <= m.keys() and m["name"] not in mapped
        ],
        semantic_status=semantic,
        limitations=[
            "in-memory adversarial client transport, not a real malicious server",
            "desktop decoder/gate exercised separately by native Rust tests",
            "four CLI executable-script peer checks run on Unix and are skipped on Windows",
            "not native WebView/keyboard/accessibility or Windows acceptance",
            "source associations are correctness checks within a profile, not per-user authorization",
            "timeout policy checked structurally; long stalled model and DNS execution are separate tests",
        ],
    )
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
