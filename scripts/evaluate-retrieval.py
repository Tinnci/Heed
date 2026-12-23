#!/usr/bin/env python3
"""Frozen, independently labeled synthetic retrieval evaluation through the actual CLI.

No remote accounts, credentials, model API, Seen or SMTP operations are used.
Reports evidence and metrics, rather than asserting that lexical results are semantic.
"""

import argparse
import hashlib
import json
import math
import os
import sqlite3
import subprocess
import tempfile
import time
from email.message import EmailMessage
from email.policy import SMTP
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
checks = load_script("schema_checks", ROOT / "scripts/test-agent-cli.py")


def metrics(ranked, relevant, k):
    positives = {key for key, grade in relevant.items() if grade > 0}
    if not positives:
        return {"recall": None, "mrr": None, "ndcg": None, "false_positive": bool(ranked)}
    head = ranked[:k]
    recall = len(set(head) & positives) / len(positives)
    mrr = next((1 / rank for rank, key in enumerate(head, 1) if key in positives), 0)
    dcg = sum(
        (2 ** relevant.get(key, 0) - 1) / math.log2(rank + 1) for rank, key in enumerate(head, 1)
    )
    ideal = sum(
        (2**grade - 1) / math.log2(rank + 1)
        for rank, grade in enumerate(sorted(relevant.values(), reverse=True)[:k], 1)
    )
    return {"recall": recall, "mrr": mrr, "ndcg": dcg / ideal, "false_positive": None}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    parser.add_argument("--corpus", type=Path, default=ROOT / "eval/retrieval/corpus.json")
    parser.add_argument("--queries", type=Path, default=ROOT / "eval/retrieval/queries.json")
    parser.add_argument("--modes", nargs="+", default=["lexical", "substring"])
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--model", type=Path, help="Verified offline model directory, required for semantic/hybrid"
    )
    args = parser.parse_args()
    if any(m in ("semantic", "hybrid") for m in args.modes) and args.model is None:
        parser.error("semantic/hybrid requires --model")
    if not __debug__:
        parser.error("assertions must be enabled")
    core = args.core.resolve(strict=True)
    corpus = json.loads(args.corpus.read_text())
    queries = json.loads(args.queries.read_text())
    environment = {key: value for key, value in os.environ.items() if not key.startswith("HEED_")}
    environment["HEED_SHARED_CORE"] = "0"
    report = {
        "version": 1,
        "synthetic": True,
        "remote_operations": False,
        "corpus_sha256": hashlib.sha256(args.corpus.read_bytes()).hexdigest(),
        "queries_sha256": hashlib.sha256(args.queries.read_bytes()).hexdigest(),
        "core_sha256": hashlib.sha256(core.read_bytes()).hexdigest(),
        "aggregation": "deduplicate chunks by mailbox entry, retain first rank; grades frozen in queries.json",
        "cutoffs": [1, 3, 10],
        "modes": {},
        "verified": False,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="heed-retrieval-eval-") as temporary:
        folder = Path(temporary)
        database = folder / "mail.db"

        def run(command):
            deadline = time.monotonic() + 90
            while True:
                result = subprocess.run(
                    command, capture_output=True, text=True, timeout=90, env=environment
                )
                if not result.returncode:
                    break
                try:
                    busy = json.loads(result.stderr)["error"]["code"] == "CORE_BUSY"
                except ValueError, KeyError:
                    busy = False
                if not busy or time.monotonic() >= deadline:
                    raise RuntimeError(f"command failed: {result.stderr}")
                time.sleep(0.1)
            assert not result.stderr, result.stderr
            return json.loads(result.stdout)

        def cli(name, params):
            command = [
                "python3",
                str(ROOT / "scripts/heed-cli.py"),
                "--core",
                str(core),
                "--db",
                str(database),
            ]
            if shared:
                command.append("--shared-core")
            command += name.split(".")
            for key in checks.CONTRACT["commands"][name]["inputSchema"].get("required", []):
                command.append(str(params[key]))
            for key, value in params.items():
                if key not in checks.CONTRACT["commands"][name]["inputSchema"].get("required", []):
                    command += ["--" + key.replace("_", "-"), str(value)]
            value = run(command)
            checks.check_schema(value, checks.CONTRACT["commands"][name]["outputSchema"])
            return value

        groups = {}
        for row in corpus["messages"]:
            groups.setdefault((row["account_id"], row["mailbox"]), []).append(row)
        entries = {}
        shared = False
        for (account, mailbox), rows in groups.items():
            fixture = folder / "fixture.json"
            fixture.write_text(
                json.dumps(
                    dict(
                        account_id=account,
                        mailbox=mailbox,
                        uidvalidity=9,
                        uidnext=len(rows) + 1,
                        complete=True,
                        entries=[
                            dict(
                                uid=i,
                                internal_date=1793000000 + i,
                                sender=row["sender"],
                                subject=row["key"],
                                flags=[],
                            )
                            for i, row in enumerate(rows, 1)
                        ],
                    )
                )
            )
            run([str(core), "sync-fixture", str(database), str(fixture)])
            entries.update(
                {
                    item["subject"]: item["id"]
                    for item in cli(
                        "message.list", dict(account_id=account, mailbox=mailbox, limit=100)
                    )["items"]
                }
            )
        reverse = {entry: key for key, entry in entries.items()}
        for row in corpus["messages"]:
            mime = EmailMessage(policy=SMTP)
            mime["From"] = row["sender"]
            mime["Subject"] = row["subject"]
            mime.set_content(row["body"])
            for attachment in row.get("attachments", []):
                mime.add_attachment(
                    attachment["text"], subtype="plain", filename=attachment["filename"]
                )
            if mime.is_multipart():
                mime.set_boundary(
                    "heed-eval-" + hashlib.sha256(row["key"].encode()).hexdigest()[:24]
                )
            path = folder / "source.eml"
            path.write_bytes(mime.as_bytes())
            run([str(core), "ingest-mime", str(database), entries[row["key"]], str(path)])
        if args.model:
            shared = True
            report["model"] = json.loads((args.model / "manifest.json").read_text())
            cli("index.model", {"directory": str(args.model.resolve())})
            deadline = time.monotonic() + 180
            while True:
                status = cli("index.semantic-status", {})
                if not status["jobs"].get("queued", 0) and not status["jobs"].get("running", 0):
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError("embedding jobs did not finish within evaluation budget")
                cli("index.build", {"limit": 100})
            assert status["indexed_chunks"] > 0, status
            assert not status["jobs"].get("failed", 0), status
            report["semantic_status"] = status
            report["aggregation"] = (
                "semantic/hybrid: best chunk per mailbox entry; lexical/substring: deduplicate by first chunk rank; grades frozen in queries.json"
            )
        for mode in args.modes:
            rows = []
            for query in queries["queries"]:
                started = time.monotonic()
                page = cli(
                    "document.search",
                    {"query": query["query"], "mode": mode, "limit": 100, **query["filters"]},
                )
                latency = (time.monotonic() - started) * 1000
                ranked = list(dict.fromkeys(reverse[item["entry_id"]] for item in page["items"]))
                # Replay evidence for all returned chunks, not only the expected winner.
                for hit in page["items"]:
                    locator = hit["locator"]
                    located = cli(
                        "document.get",
                        dict(
                            entry_id=hit["entry_id"],
                            id=hit["document_id"],
                            offset=locator["start"],
                            max_chars=locator["end"] - locator["start"],
                            if_source_version=hit["source_version"],
                        ),
                    )
                    assert located["part_key"] == hit["part_key"]
                    assert located["source_id"] == hit["source_id"]
                    assert located["end_offset"] == locator["end"]
                    assert located["source_trust"] == "untrusted"
                rows.append(
                    dict(
                        id=query["id"],
                        category=query["category"],
                        ranked=ranked,
                        expected=query["relevant"],
                        chunk_count=len(page["items"]),
                        latency_ms=round(latency, 3),
                        output_bytes=len(json.dumps(page).encode()),
                        metrics={
                            str(k): metrics(ranked, query["relevant"], k) for k in report["cutoffs"]
                        },
                    )
                )
            aggregate = {}
            for category in ["all", *sorted({row["category"] for row in rows})]:
                selected = [row for row in rows if category == "all" or row["category"] == category]
                aggregate[category] = {}
                for k in report["cutoffs"]:
                    aggregate[category][str(k)] = {}
                    for metric in ("recall", "mrr", "ndcg", "false_positive"):
                        values = [
                            row["metrics"][str(k)][metric]
                            for row in selected
                            if row["metrics"][str(k)][metric] is not None
                        ]
                        aggregate[category][str(k)][metric] = (
                            sum(values) / len(values) if values else None
                        )
            report["modes"][mode] = dict(queries=rows, aggregate=aggregate)
        with sqlite3.connect(database) as db:
            assert db.execute("SELECT count(*) FROM operation_outbox").fetchone()[0] == 0
            assert db.execute("SELECT count(*) FROM submissions").fetchone()[0] == 0
            assert db.execute("SELECT count(*) FROM interaction_events").fetchone()[0] == 0
        report["verified"] = True
    args.output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
    print(
        json.dumps(
            {mode: data["aggregate"]["all"] for mode, data in report["modes"].items()}, indent=2
        )
    )


if __name__ == "__main__":
    main()
