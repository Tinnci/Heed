#!/usr/bin/env python3
"""Unit tests for scripts/heed_metrics_diff.py."""

from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import heed_metrics_diff  # noqa: E402


class HeedMetricsDiffTests(unittest.TestCase):
    def _sample_snapshot(
        self,
        *,
        health: str,
        anomalies: list[dict[str, str]],
        sqlite_allocated: int,
        sqlite_free: int,
        blobs_bytes: int,
        search_count: int,
        search_total_us: int,
        search_max_us: int,
        search_errors: int,
        search_buckets: list[int],
        rss_bytes: int = 16_000_000,
    ) -> dict[str, object]:
        return {
            "health": health,
            "anomalies": anomalies,
            "storage": {
                "sqlite_allocated_bytes": sqlite_allocated,
                "sqlite_free_bytes": sqlite_free,
                "logical_bytes": {"raw_mime": 1000, "document_text": 500},
            },
            "layout": {
                "blobs_bytes": blobs_bytes,
                "blobs_files": 2,
                "index_db_bytes": 4096,
            },
            "process": {
                "rss_bytes": rss_bytes,
                "peak_rss_bytes": rss_bytes + 4096,
                "user_cpu_us": 12000,
                "sys_cpu_us": 3000,
                "threads": 4,
                "open_fds": 18,
            },
            "timings": {
                "bucket_upper_bounds_us": [100, 1000, 10000, None],
                "samples": {
                    "search_local": {
                        "count": search_count,
                        "errors": search_errors,
                        "total_us": search_total_us,
                        "max_us": search_max_us,
                        "buckets": search_buckets,
                    }
                },
            },
        }

    def test_diff_detects_degradation_anomalies_and_p95_deltas(self) -> None:
        base = self._sample_snapshot(
            health="healthy",
            anomalies=[
                {
                    "code": "sqlite_fragmented",
                    "severity": "warning",
                    "message": "old fragmentation",
                }
            ],
            sqlite_allocated=10000,
            sqlite_free=1000,
            blobs_bytes=2000,
            search_count=10,
            search_total_us=5000,
            search_max_us=900,
            search_errors=0,
            search_buckets=[8, 2, 0, 0],
        )
        curr = self._sample_snapshot(
            health="degraded",
            anomalies=[
                {
                    "code": "runtime_errors",
                    "severity": "warning",
                    "message": "search_local had 2 errors",
                }
            ],
            sqlite_allocated=14000,
            sqlite_free=500,
            blobs_bytes=3500,
            search_count=20,
            search_total_us=20000,
            search_max_us=5000,
            search_errors=2,
            search_buckets=[5, 10, 5, 0],
            rss_bytes=20_000_000,
        )

        diff = heed_metrics_diff.diff_snapshots(base, curr)
        self.assertEqual(diff["health"]["baseline"], "healthy")
        self.assertEqual(diff["health"]["current"], "degraded")
        self.assertTrue(diff["health"]["degraded"])
        self.assertEqual([a["code"] for a in diff["anomalies_added"]], ["runtime_errors"])
        self.assertEqual([a["code"] for a in diff["anomalies_resolved"]], ["sqlite_fragmented"])
        self.assertEqual(diff["storage"]["sqlite_allocated_bytes"]["delta"], 4000)
        self.assertEqual(diff["layout"]["blobs_bytes"]["delta"], 1500)
        self.assertEqual(diff["process"]["rss_bytes"]["delta"], 4_000_000)

        sl = diff["timings"]["search_local"]
        self.assertEqual(sl["count"]["delta"], 10)
        self.assertEqual(sl["errors"]["delta"], 2)
        self.assertEqual(sl["mean_us"]["baseline"], 500.0)
        self.assertEqual(sl["mean_us"]["current"], 1000.0)
        self.assertEqual(sl["max_us"]["delta"], 4100)
        self.assertEqual(sl["p95_upper_us"]["baseline"], 1000)
        self.assertEqual(sl["p95_upper_us"]["current"], 10000)
        self.assertEqual(sl["p95_upper_us"]["delta"], 9000)
        self.assertTrue(heed_metrics_diff.has_regression(diff))

    def test_cli_fail_on_regression_exit_codes(self) -> None:
        healthy = self._sample_snapshot(
            health="healthy",
            anomalies=[],
            sqlite_allocated=1000,
            sqlite_free=0,
            blobs_bytes=100,
            search_count=10,
            search_total_us=1000,
            search_max_us=200,
            search_errors=0,
            search_buckets=[10, 0, 0, 0],
        )
        degraded = self._sample_snapshot(
            health="degraded",
            anomalies=[
                {
                    "code": "index_jobs_failed",
                    "severity": "warning",
                    "message": "1 failed job",
                }
            ],
            sqlite_allocated=1000,
            sqlite_free=0,
            blobs_bytes=100,
            search_count=10,
            search_total_us=1000,
            search_max_us=200,
            search_errors=0,
            search_buckets=[10, 0, 0, 0],
        )

        with tempfile.TemporaryDirectory() as tmp:
            base_path = Path(tmp) / "base.json"
            curr_path = Path(tmp) / "curr.json"
            base_path.write_text(json.dumps(healthy), encoding="utf-8")
            curr_path.write_text(json.dumps(degraded), encoding="utf-8")

            out_fail = io.StringIO()
            with redirect_stdout(out_fail):
                rc_fail = heed_metrics_diff.main(
                    [str(base_path), str(curr_path), "--fail-on-regression"]
                )
            self.assertEqual(rc_fail, 1)
            self.assertTrue(json.loads(out_fail.getvalue())["health"]["degraded"])

            out_ok = io.StringIO()
            with redirect_stdout(out_ok):
                rc_ok = heed_metrics_diff.main(
                    [str(curr_path), str(base_path), "--fail-on-regression"]
                )
            self.assertEqual(rc_ok, 0)
            self.assertFalse(json.loads(out_ok.getvalue())["health"]["degraded"])


if __name__ == "__main__":
    unittest.main()
