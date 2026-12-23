#!/usr/bin/env python3
"""Validate frozen intelligence fixtures and measure actual CLI retrieval (no downloads)."""

import argparse
import copy
import hashlib
import json
import math
import os
import platform
import resource
import signal
import statistics
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "eval/intelligence"
retrieval = load_script("retrieval_baseline", ROOT / "scripts/evaluate-retrieval.py")


def read_data():
    manifest = json.loads((DATA / "manifest.json").read_text())
    for name, digest in manifest["files"].items():
        if hashlib.sha256((DATA / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"frozen dataset hash mismatch: {name}")
    return manifest, *(
        json.loads((DATA / name).read_text())
        for name in ("corpus.json", "queries.json", "summaries.json")
    )


def validate(corpus, queries, summaries):
    def require(condition, message):
        if not condition:
            raise ValueError(message)

    rows = corpus["messages"]
    qs = queries["queries"]
    cases = summaries["cases"]
    require(len(rows) >= 100 and len(qs) >= 100 and len(cases) >= 50, "minimum fixture counts")
    by_key = {row["key"]: row for row in rows}
    require(len(by_key) == len(rows), "duplicate message identity")
    families = {family["id"]: family["split"] for family in corpus["families"]}
    require(len(families) == len(corpus["families"]), "duplicate source family")
    for collection, identity in ((rows, "key"), (qs, "id"), (cases, "id")):
        require(
            len({row[identity] for row in collection}) == len(collection), "duplicate case identity"
        )
        for row in collection:
            require(
                families.get(row["source_family"]) == row["split"], "source-family split leakage"
            )
    require(
        {row["split"] for row in rows} == {"development", "calibration", "locked"}, "missing split"
    )
    require(len({row["language"] for row in rows}) >= 3, "multilingual coverage")
    require(sum(not q["relevant"] for q in qs) >= 20, "negative query coverage")
    require(sum(q["category"] == "attachment" for q in qs) >= 20, "attachment query coverage")
    for q in qs:
        require(
            bool(q["relevant"]) == bool(q["required_evidence"]), "query label/evidence mismatch"
        )
        for key in q["relevant"]:
            require(
                key in by_key and by_key[key]["source_family"] == q["source_family"],
                "cross-family relevance",
            )
        for span in q["required_evidence"]:
            require(
                span["message_key"] in q["relevant"],
                "evidence does not support a labeled relevant message",
            )
            row = by_key[span["message_key"]]
            text = (
                row["body"]
                if span["part"] == "body"
                else row["attachments"][int(span["part"].split(":")[1])]["text"]
            )
            require(span["text"] in text, "missing retrieval evidence")
            if q["category"] == "attachment":
                require(span["text"] not in row["body"], "attachment answer leaked into body")
    for case in cases:
        require(
            case["message_key"] in by_key
            and by_key[case["message_key"]]["source_family"] == case["source_family"],
            "summary source mismatch",
        )
        for claim in case["expected_claims"]:
            span = claim["evidence"]
            require(span["message_key"] == case["message_key"], "summary evidence source mismatch")
            row = by_key[span["message_key"]]
            text = (
                row["body"]
                if span["part"] == "body"
                else row["attachments"][int(span["part"].split(":")[1])]["text"]
            )
            require(
                text[span["start"] : span["end"]] == span["text"] == claim["text"],
                "invalid Unicode evidence coordinates",
            )
    return {
        "messages": len(rows),
        "documents": sum(1 + len(row["attachments"]) for row in rows),
        "queries": len(qs),
        "summary_cases": len(cases),
        "source_families": len(families),
        "english_query_non_english_source_cases": sum(
            q["category"] == "cross_language"
            and by_key[next(iter(q["relevant"]))]["language"] != "en"
            for q in qs
        ),
    }


class IntegrityTests(unittest.TestCase):
    def setUp(self):
        self.manifest, self.corpus, self.queries, self.summaries = read_data()

    def test_frozen_fixtures(self):
        self.assertEqual(validate(self.corpus, self.queries, self.summaries)["queries"], 120)

    def test_family_leakage_rejected(self):
        corpus = copy.deepcopy(self.corpus)
        corpus["messages"][0]["split"] = "locked"
        with self.assertRaisesRegex(ValueError, "split leakage"):
            validate(corpus, self.queries, self.summaries)

    def test_wrong_locator_rejected(self):
        summaries = copy.deepcopy(self.summaries)
        summaries["cases"][0]["expected_claims"][0]["evidence"]["start"] += 1
        with self.assertRaisesRegex(ValueError, "coordinates"):
            validate(self.corpus, self.queries, summaries)

    def test_duplicate_identity_rejected(self):
        queries = copy.deepcopy(self.queries)
        queries["queries"][1]["id"] = queries["queries"][0]["id"]
        with self.assertRaisesRegex(ValueError, "duplicate case"):
            validate(self.corpus, queries, self.summaries)

    def test_cross_family_evidence_rejected(self):
        queries = copy.deepcopy(self.queries)
        queries["queries"][1]["required_evidence"][0]["message_key"] = "mail-119"
        with self.assertRaisesRegex(ValueError, "labeled relevant"):
            validate(self.corpus, queries, self.summaries)

    def test_attachment_answer_leak_rejected(self):
        corpus = copy.deepcopy(self.corpus)
        corpus["messages"][1]["body"] += self.queries["queries"][1]["required_evidence"][0]["text"]
        with self.assertRaisesRegex(ValueError, "leaked into body"):
            validate(corpus, self.queries, self.summaries)

    def test_metric_known_answers(self):
        result = retrieval.metrics(["irrelevant", "a"], {"a": 3}, 3)
        self.assertEqual(result["recall"], 1)
        self.assertEqual(result["mrr"], 0.5)
        self.assertAlmostEqual(result["ndcg"], 1 / math.log2(3))
        self.assertFalse(retrieval.metrics([], {}, 10)["false_positive"])
        self.assertTrue(retrieval.metrics(["a"], {}, 10)["false_positive"])
        self.assertIsNone(retrieval.metrics([], {}, 10)["recall"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
    parser.add_argument(
        "--split", choices=["development", "calibration", "locked", "all"], default="development"
    )
    parser.add_argument(
        "--modes",
        nargs="+",
        choices=["lexical", "substring", "semantic", "hybrid"],
        default=["lexical"],
    )
    parser.add_argument("--model", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--allow-locked",
        action="store_true",
        help="Explicitly authorize held-out execution; never use its output to tune",
    )
    parser.add_argument("--timeout-seconds", type=int, default=900)
    args = parser.parse_args()
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(IntegrityTests)
        return 0 if unittest.TextTestRunner(verbosity=0).run(suite).wasSuccessful() else 1
    if args.split in ("locked", "all") and not args.allow_locked:
        parser.error("held-out execution requires --allow-locked; use development for tuning")
    if args.timeout_seconds <= 0:
        parser.error("--timeout-seconds must be positive")
    if not args.output:
        parser.error("--output is required for measurements")
    if any(mode in ("semantic", "hybrid") for mode in args.modes) and args.model is None:
        parser.error("semantic/hybrid requires an explicitly installed --model")
    manifest, corpus, queries, summaries = read_data()
    counts = validate(corpus, queries, summaries)

    def selected(row):
        return args.split == "all" or row["split"] == args.split

    corpus = {**corpus, "messages": [row for row in corpus["messages"] if selected(row)]}
    queries = {**queries, "queries": [row for row in queries["queries"] if selected(row)]}
    with tempfile.TemporaryDirectory(prefix="heed-intelligence-baseline-") as temporary:
        folder = Path(temporary)
        for name, content in (("corpus.json", corpus), ("queries.json", queries)):
            (folder / name).write_text(json.dumps(content, ensure_ascii=False))
        command = [
            sys.executable,
            str(ROOT / "scripts/evaluate-retrieval.py"),
            "--core",
            str(args.core.resolve()),
            "--corpus",
            str(folder / "corpus.json"),
            "--queries",
            str(folder / "queries.json"),
            "--modes",
            *args.modes,
            "--output",
            str(folder / "result.json"),
        ]
        if args.model:
            command += ["--model", str(args.model.resolve())]
        # Independent harness health check: a literal known token must round-trip.
        # This is not a frozen quality query and is excluded from all quality metrics.
        probe_row = corpus["messages"][0]
        (folder / "probe-corpus.json").write_text(json.dumps({"messages": [probe_row]}))
        (folder / "probe-queries.json").write_text(
            json.dumps(
                {
                    "queries": [
                        dict(
                            id="harness-literal-probe",
                            category="harness_only",
                            query=probe_row["subject"].split()[0],
                            filters={
                                "account_id": probe_row["account_id"],
                                "mailbox": probe_row["mailbox"],
                            },
                            relevant={probe_row["key"]: 3},
                        )
                    ]
                }
            )
        )
        probe_command = [
            sys.executable,
            str(ROOT / "scripts/evaluate-retrieval.py"),
            "--core",
            str(args.core.resolve()),
            "--corpus",
            str(folder / "probe-corpus.json"),
            "--queries",
            str(folder / "probe-queries.json"),
            "--modes",
            "lexical",
            "--output",
            str(folder / "probe-result.json"),
        ]
        subprocess.run(probe_command, check=True, timeout=90, stdout=subprocess.DEVNULL)
        probe = json.loads((folder / "probe-result.json").read_text())
        if probe["modes"]["lexical"]["aggregate"]["all"]["1"]["recall"] != 1:
            raise RuntimeError("literal retrieval smoke failed; quality report is invalid")
        start = time.monotonic()
        process = subprocess.Popen(command, start_new_session=True)
        try:
            code = process.wait(timeout=args.timeout_seconds)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            raise
        if code:
            raise subprocess.CalledProcessError(code, command)
        elapsed = time.monotonic() - start
        result = json.loads((folder / "result.json").read_text())
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
        resources = dict(
            max_child_rss=usage.ru_maxrss,
            rss_unit="KiB on Linux; bytes on macOS",
            user_cpu_seconds=usage.ru_utime,
            system_cpu_seconds=usage.ru_stime,
        )
    cpu = (
        next(
            (
                line.split(":", 1)[1].strip()
                for line in Path("/proc/cpuinfo").read_text().splitlines()
                if line.startswith("model name")
            ),
            "unknown",
        )
        if Path("/proc/cpuinfo").exists()
        else platform.processor()
    )
    mem = (
        next(
            (
                line.split(":", 1)[1].strip()
                for line in Path("/proc/meminfo").read_text().splitlines()
                if line.startswith("MemTotal")
            ),
            "unknown",
        )
        if Path("/proc/meminfo").exists()
        else "unknown"
    )
    result["intelligence_baseline"] = dict(
        harness_probe={"verified": True, "excluded_from_quality_metrics": True},
        identity=manifest["identity"],
        frozen_manifest_sha256=hashlib.sha256((DATA / "manifest.json").read_bytes()).hexdigest(),
        dataset_hashes=manifest["files"],
        full_counts=counts,
        split=args.split,
        measured_messages=len(corpus["messages"]),
        measured_queries=len(queries["queries"]),
        host=dict(
            platform=platform.platform(),
            cpu=cpu,
            logical_cpus=os.cpu_count(),
            memory=mem,
            python=platform.python_version(),
            isolation="Shared development host; no exclusive CPU/memory reservation",
        ),
        wall_seconds=elapsed,
        resource_measurement=resources,
        limits=dict(harness_wall_seconds=args.timeout_seconds, individual_cli_timeout_seconds=90),
        measurement_scope="Resource child maximum includes the preceding harness probe; CLI wall latency includes Python/core startup and IPC; getrusage maximum child RSS is not aggregate concurrent memory and does not reliably account for detached shared-owner/inference workers. Synthetic small corpus on this host; no production SLO asserted.",
        remaining_gates=[
            (
                "Calibration/locked model comparison and isolated lifecycle measurements."
                if all(mode in args.modes for mode in ("semantic", "hybrid"))
                else "Real offline semantic/hybrid comparison and model lifecycle measurements."
            ),
            "Generated-summary inference, two-reviewer claim/abstention evaluation and disagreement counts.",
            "Cached read/queue/control responsiveness during concurrent backfill.",
            "Large corpus, native Windows/macOS, packaged and battery/thermal qualification.",
        ],
        limitations=[
            *manifest["limitations"],
            "The nominal cross_language category contains 24 English paraphrases: 16 non-English source cases and 8 English controls. Report the actual language count separately.",
        ],
    )
    for mode in result["modes"].values():
        latencies = sorted(row["latency_ms"] for row in mode["queries"])
        mode["latency_summary_ms"] = dict(
            median=statistics.median(latencies),
            p95=latencies[max(0, math.ceil(0.95 * len(latencies)) - 1)],
            max=max(latencies),
        )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
