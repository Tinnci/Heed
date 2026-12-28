#!/usr/bin/env python3
"""Compare two Heed get_runtime_status JSON snapshots and report deltas."""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path
from typing import Any

_HEALTH_RANK = {"healthy": 0, "degraded": 1, "broken": 2}


def _num_delta(base: int | float | None, curr: int | float | None) -> dict[str, Any]:
    if base is None and curr is None:
        return {"baseline": None, "current": None, "delta": None}
    b = 0 if base is None else base
    c = 0 if curr is None else curr
    return {"baseline": base, "current": curr, "delta": c - b}


def _p95_upper_us(sample: dict[str, Any] | None, bounds: list[int | None]) -> int | None:
    if not sample or not bounds:
        return None
    buckets = sample.get("buckets")
    if not isinstance(buckets, list) or not buckets:
        return None
    total = sum(int(v) for v in buckets if isinstance(v, (int, float)))
    if total <= 0:
        return None
    threshold = math.ceil(0.95 * total)
    cumulative = 0
    for idx, raw in enumerate(buckets):
        cumulative += int(raw) if isinstance(raw, (int, float)) else 0
        if cumulative >= threshold:
            return bounds[idx] if idx < len(bounds) else None
    return None


def _mean_us(sample: dict[str, Any] | None) -> float | None:
    if not sample:
        return None
    count = sample.get("count")
    total_us = sample.get("total_us")
    if not isinstance(count, (int, float)) or count <= 0:
        return None
    if not isinstance(total_us, (int, float)):
        return None
    return round(float(total_us) / float(count), 2)


def _anomaly_key(item: dict[str, Any]) -> tuple[str, str, str]:
    return (
        str(item.get("code", "")),
        str(item.get("severity", "")),
        str(item.get("message", "")),
    )


def diff_snapshots(baseline: dict[str, Any], current: dict[str, Any]) -> dict[str, Any]:
    base_health = str(baseline.get("health", "unknown"))
    curr_health = str(current.get("health", "unknown"))
    base_rank = _HEALTH_RANK.get(base_health, -1)
    curr_rank = _HEALTH_RANK.get(curr_health, -1)
    health_degraded = base_rank >= 0 and curr_rank > base_rank

    base_anomalies = {
        _anomaly_key(a): a for a in (baseline.get("anomalies") or []) if isinstance(a, dict)
    }
    curr_anomalies = {
        _anomaly_key(a): a for a in (current.get("anomalies") or []) if isinstance(a, dict)
    }
    anomalies_added = [
        curr_anomalies[k] for k in sorted(curr_anomalies.keys() - base_anomalies.keys())
    ]
    anomalies_resolved = [
        base_anomalies[k] for k in sorted(base_anomalies.keys() - curr_anomalies.keys())
    ]

    base_storage = baseline.get("storage") or {}
    curr_storage = current.get("storage") or {}
    base_logical = base_storage.get("logical_bytes") or {}
    curr_logical = curr_storage.get("logical_bytes") or {}
    logical_keys = sorted(set(base_logical) | set(curr_logical))
    storage_diff = {
        "sqlite_allocated_bytes": _num_delta(
            base_storage.get("sqlite_allocated_bytes"),
            curr_storage.get("sqlite_allocated_bytes"),
        ),
        "sqlite_free_bytes": _num_delta(
            base_storage.get("sqlite_free_bytes"),
            curr_storage.get("sqlite_free_bytes"),
        ),
        "logical_bytes": {
            key: _num_delta(base_logical.get(key), curr_logical.get(key)) for key in logical_keys
        },
    }

    base_layout = baseline.get("layout") or {}
    curr_layout = current.get("layout") or {}
    layout_diff = {
        key: _num_delta(base_layout.get(key), curr_layout.get(key))
        for key in ("blobs_bytes", "blobs_files", "index_db_bytes")
    }

    base_timings = baseline.get("timings") or {}
    curr_timings = current.get("timings") or {}
    base_bounds = list(base_timings.get("bucket_upper_bounds_us") or [])
    curr_bounds = list(curr_timings.get("bucket_upper_bounds_us") or [])
    base_samples = base_timings.get("samples") or {}
    curr_samples = curr_timings.get("samples") or {}
    timings_diff: dict[str, Any] = {}
    for key in sorted(set(base_samples) | set(curr_samples)):
        bs = base_samples.get(key)
        cs = curr_samples.get(key)
        timings_diff[key] = {
            "count": _num_delta(
                bs.get("count") if isinstance(bs, dict) else None,
                cs.get("count") if isinstance(cs, dict) else None,
            ),
            "errors": _num_delta(
                bs.get("errors", 0) if isinstance(bs, dict) else None,
                cs.get("errors", 0) if isinstance(cs, dict) else None,
            ),
            "mean_us": _num_delta(_mean_us(bs), _mean_us(cs)),
            "max_us": _num_delta(
                bs.get("max_us") if isinstance(bs, dict) else None,
                cs.get("max_us") if isinstance(cs, dict) else None,
            ),
            "p95_upper_us": _num_delta(
                _p95_upper_us(bs, base_bounds),
                _p95_upper_us(cs, curr_bounds),
            ),
        }

    base_process = baseline.get("process") or {}
    curr_process = current.get("process") or {}
    process_diff = {
        key: _num_delta(base_process.get(key), curr_process.get(key))
        for key in (
            "rss_bytes",
            "peak_rss_bytes",
            "user_cpu_us",
            "sys_cpu_us",
            "threads",
            "open_fds",
        )
    }

    return {
        "health": {
            "baseline": base_health,
            "current": curr_health,
            "degraded": health_degraded,
        },
        "anomalies_added": anomalies_added,
        "anomalies_resolved": anomalies_resolved,
        "storage": storage_diff,
        "layout": layout_diff,
        "process": process_diff,
        "timings": timings_diff,
    }


def has_regression(diff: dict[str, Any]) -> bool:
    if diff.get("health", {}).get("degraded"):
        return True
    if diff.get("anomalies_added"):
        return True
    for sample in (diff.get("timings") or {}).values():
        delta = (sample.get("errors") or {}).get("delta")
        if isinstance(delta, (int, float)) and delta > 0:
            return True
    return False


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Diff two Heed get_runtime_status JSON snapshots.")
    parser.add_argument("baseline", type=Path, help="Path to baseline snapshot JSON.")
    parser.add_argument("current", type=Path, help="Path to current snapshot JSON.")
    parser.add_argument("--pretty", action="store_true", help="Pretty-print JSON output.")
    parser.add_argument(
        "--fail-on-regression",
        action="store_true",
        help="Exit 1 if health degrades, new anomalies appear, or sample errors increase.",
    )
    args = parser.parse_args(argv)

    baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
    current = json.loads(args.current.read_text(encoding="utf-8"))
    diff = diff_snapshots(baseline, current)
    indent = 2 if args.pretty else None
    print(json.dumps(diff, ensure_ascii=False, indent=indent, sort_keys=False))
    if args.fail_on_regression and has_regression(diff):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
