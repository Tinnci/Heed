#!/usr/bin/env python3
"""Bounded Linux shared-owner cached-read/control probe during real offline backfill.

Uses disposable synthetic mail, no IMAP/SMTP/network model provider. This is not a
large-mailbox or native packaged performance acceptance. Explicit model required.
"""

import argparse
import hashlib
import json
import math
import os
import platform
import sqlite3
import statistics
import subprocess
import tempfile
import threading
import time
from email.message import EmailMessage
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("runtime_cli", ROOT / "scripts/heed-cli.py")


def distribution(values):
    values = sorted(values)
    if not values:
        return {"samples": 0}
    return {
        "samples": len(values),
        "min_ms": values[0],
        "median_ms": statistics.median(values),
        "p95_ms": values[math.ceil(0.95 * len(values)) - 1],
        "max_ms": values[-1],
    }


def owner_pid(core, database):
    expected = [str(core).encode(), b"owner", str(database).encode()]
    for path in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            if path.read_bytes().split(b"\0")[:3] == expected:
                return int(path.parent.name)
        except FileNotFoundError, ProcessLookupError, PermissionError:
            continue
    raise RuntimeError("shared owner PID was not observed")


class MemorySampler:
    def __init__(self, owner):
        self.owner = owner
        self.stop = threading.Event()
        self.samples = []
        self.error = None
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    def run(self):
        try:
            while not self.stop.is_set():
                statuses = {}
                for path in Path("/proc").glob("[0-9]*/status"):
                    try:
                        lines = path.read_text().splitlines()
                        fields = {
                            line.split(":", 1)[0]: line.split(":", 1)[1].strip()
                            for line in lines
                            if ":" in line
                        }
                        statuses[int(path.parent.name)] = {
                            "parent": int(fields["PPid"]),
                            "rss_kib": int(fields.get("VmRSS", "0 kB").split()[0]),
                            "hwm_kib": int(fields.get("VmHWM", "0 kB").split()[0]),
                        }
                    except FileNotFoundError, ProcessLookupError, PermissionError:
                        continue
                selected = {self.owner}
                while True:
                    expanded = selected | {
                        pid for pid, status in statuses.items() if status["parent"] in selected
                    }
                    if expanded == selected:
                        break
                    selected = expanded
                processes = {str(pid): statuses[pid] for pid in selected if pid in statuses}
                self.samples.append(
                    {
                        "at": time.monotonic(),
                        "processes": processes,
                        "aggregate_rss_kib": sum(row["rss_kib"] for row in processes.values()),
                    }
                )
                self.stop.wait(0.05)
        except BaseException as error:
            self.error = error

    def finish(self):
        self.stop.set()
        self.thread.join(timeout=2)
        if self.thread.is_alive() or self.error:
            raise RuntimeError(f"memory monitor failed: {self.error}")
        if not self.samples or not max(row["aggregate_rss_kib"] for row in self.samples):
            raise RuntimeError("no owner memory samples observed")
        return {
            "sample_interval_seconds": 0.05,
            "samples": len(self.samples),
            "sampled_peak_aggregate_rss_kib": max(row["aggregate_rss_kib"] for row in self.samples),
            "observed_processes": sorted({pid for row in self.samples for pid in row["processes"]}),
            "scope": "Linux /proc owner plus currently observed descendants; sampled aggregate RSS double-counts shared pages and can miss short-lived peaks. Does not include CLI proxies or unrelated processes.",
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, required=True)
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--messages", type=int, default=48)
    parser.add_argument("--load-seconds", type=float, default=5)
    args = parser.parse_args()
    if platform.system() != "Linux" or not Path("/proc").exists():
        parser.error(
            "this reference probe requires Linux /proc; other native platforms remain unqualified"
        )
    if not 16 <= args.messages <= 64 or not 1 <= args.load_seconds <= 20:
        parser.error("bounded probe requires 16..64 messages and 1..20 load seconds")
    core = args.core.resolve(strict=True)
    model = args.model.resolve(strict=True)
    manifest = json.loads((model / "manifest.json").read_text())
    # Isolated invocation only: no inherited account, provider or runtime configuration.
    for key in list(os.environ):
        if key.startswith("HEED_"):
            del os.environ[key]
    os.environ["HEED_OWNER_IDLE_SECONDS"] = "1"
    report = {
        "version": 1,
        "synthetic": True,
        "remote_operations": False,
        "verified": False,
        "core_sha256": hashlib.sha256(core.read_bytes()).hexdigest(),
        "model": manifest,
        "host": {
            "platform": platform.platform(),
            "logical_cpus": os.cpu_count(),
            "cpu": next(
                (
                    line.split(":", 1)[1].strip()
                    for line in Path("/proc/cpuinfo").read_text().splitlines()
                    if line.startswith("model name")
                ),
                "unknown",
            ),
            "memory": next(
                (
                    line.split(":", 1)[1].strip()
                    for line in Path("/proc/meminfo").read_text().splitlines()
                    if line.startswith("MemTotal")
                ),
                "unknown",
            ),
        },
        "limits": {
            "messages": args.messages,
            "load_seconds": args.load_seconds,
            "cold_start_deadline_seconds": 60,
            "per_cli_deadline_seconds": 90,
            "cached_read_characters": 512,
        },
        "limitations": [
            "Small synthetic corpus, single shared development host, no CPU/memory reservation.",
            "Persistent framed RPC timings exclude process startup and differ from one-shot CLI measurements.",
            "Observed backfill progress does not prove starvation bounds; deterministic scheduler tests establish admission invariants.",
            "No IMAP concurrency, blocked SMTP, battery, thermal, large corpus or native packaged acceptance.",
            "No production latency/memory SLO asserted.",
        ],
    }
    clients = []
    sampler = None
    try:
        with tempfile.TemporaryDirectory(prefix="heed-runtime-eval-") as temporary:
            folder = Path(temporary)
            database = folder / "mail.db"
            fixture = folder / "fixture.json"
            fixture.write_text(
                json.dumps(
                    {
                        "account_id": "runtime-eval",
                        "mailbox": "INBOX",
                        "uidvalidity": 1,
                        "uidnext": args.messages + 1,
                        "complete": True,
                        "entries": [
                            {
                                "uid": i + 1,
                                "internal_date": i + 1,
                                "sender": "runtime@example.invalid",
                                "subject": f"runtime-{i:03d}",
                                "flags": [],
                            }
                            for i in range(args.messages)
                        ],
                    }
                )
            )

            def command(*arguments):
                subprocess.run(
                    [str(core), *map(str, arguments)], check=True, capture_output=True, timeout=90
                )

            command("sync-fixture", database, fixture)
            bootstrap = cli.Core(core, database, None)
            entries = bootstrap.call("list_messages", {"limit": 100})["items"]
            bootstrap.close()
            for row in entries:
                mime = EmailMessage()
                mime["From"] = "runtime@example.invalid"
                mime["Subject"] = row["subject"]
                mime.set_content(
                    f"Cached content for {row['subject']}. The harbor review is on Tuesday and the materials budget is 7200 EUR.\n"
                    * 36
                )
                source = folder / "source.eml"
                source.write_bytes(mime.as_bytes())
                command("ingest-mime", database, row["id"], source)
            foreground = cli.Core(core, database, None, shared=True)
            clients.append(foreground)
            control = cli.Core(core, database, None, shared=True)
            clients.append(control)
            assert control.call("set_background_indexing", {"mode": "paused"})["mode"] == "paused"
            assert control.call("get_background_indexing")["automatic_processing"]
            target = entries[0]["id"]

            def timed(client, method, params=None):
                start = time.monotonic()
                result = client.call(method, params)
                return result, (time.monotonic() - start) * 1000

            def observe():
                body, read_ms = timed(
                    foreground, "read_message", {"id": target, "view": "text", "max_chars": 512}
                )
                # The canonical text response may expose content under body or text.
                assert entries[0]["subject"] in json.dumps(body), body
                _, control_ms = timed(control, "get_runtime_status")
                status = control.call("get_semantic_status")
                return {
                    "read_ms": read_ms,
                    "control_ms": control_ms,
                    "indexed_chunks": status["indexed_chunks"],
                    "jobs": status["jobs"],
                }

            idle = [observe() for _ in range(30)]
            report["idle"] = {
                "cached_read": distribution([row["read_ms"] for row in idle]),
                "control": distribution([row["control_ms"] for row in idle]),
            }
            control.call("configure_embedding_model", {"directory": str(model)})
            before = control.call("get_semantic_status")
            assert (
                before["available_in_binary"] and before["jobs"].get("queued", 0) >= args.messages
            ), before
            sampler = MemorySampler(owner_pid(core, database))
            cold_start = time.monotonic()
            control.call("set_background_indexing", {"mode": "running"})
            warmup = []
            loaded = False
            while time.monotonic() - cold_start < 60:
                sample = observe()
                warmup.append(sample)
                if sample["indexed_chunks"] > 0:
                    loaded = True
                    break
                if sample["jobs"].get("failed", 0):
                    raise RuntimeError(f"backfill failed during cold start: {sample}")
                time.sleep(0.02)
            if not loaded:
                raise RuntimeError("no background publication within cold-start budget")
            report["cold_start_to_first_publication_seconds"] = time.monotonic() - cold_start
            active = []
            started = time.monotonic()
            initial_chunks = warmup[-1]["indexed_chunks"]
            while time.monotonic() - started < args.load_seconds:
                sample = observe()
                active.append(sample)
                if not sample["jobs"].get("queued", 0) and not sample["jobs"].get("running", 0):
                    break
                time.sleep(0.01)
            report["active"] = {
                "elapsed_seconds": time.monotonic() - started,
                "cached_read": distribution([row["read_ms"] for row in active]),
                "control": distribution([row["control_ms"] for row in active]),
                "initial_indexed_chunks": initial_chunks,
                "final_indexed_chunks": active[-1]["indexed_chunks"],
                "first_jobs": active[0]["jobs"],
                "last_jobs": active[-1]["jobs"],
            }
            report["cold_start_foreground"] = {
                "cached_read": distribution([row["read_ms"] for row in warmup]),
                "control": distribution([row["control_ms"] for row in warmup]),
            }
            _, report["pause_ms"] = timed(control, "set_background_indexing", {"mode": "paused"})
            _, report["cancel_ms"] = timed(control, "cancel_index_jobs")
            final = control.call("get_semantic_status")
            assert not final["jobs"].get("queued", 0) and not final["jobs"].get("running", 0), final
            report["final_status"] = final
            report["memory"] = sampler.finish()
            sampler = None
            for key in ("cached_read", "control"):
                report["active"][key]["p95_ratio_to_idle"] = (
                    report["active"][key]["p95_ms"] / report["idle"][key]["p95_ms"]
                )
            with sqlite3.connect(f"file:{database}?mode=ro", uri=True) as connection:
                for table in ("operation_outbox", "submissions", "interaction_events"):
                    assert connection.execute(f"SELECT count(*) FROM {table}").fetchone()[0] == 0
            report["verified"] = len(active) >= 20 and active[-1]["indexed_chunks"] > initial_chunks
            if not report["verified"]:
                report["failure"] = (
                    "Need at least 20 active samples and additional background publication; current fixture did not qualify the probe."
                )
            report["samples"] = {"cold_start": warmup, "active": active}
    finally:
        if sampler:
            sampler.finish()
        for client in reversed(clients):
            client.close()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(
        json.dumps(
            {
                key: value
                for key, value in report.items()
                if key
                in (
                    "verified",
                    "idle",
                    "active",
                    "cold_start_to_first_publication_seconds",
                    "memory",
                    "pause_ms",
                    "cancel_ms",
                )
            },
            indent=2,
        )
    )
    return 0 if report["verified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
