#!/usr/bin/env python3
"""Offline tests for event evidence validation and aggregate-only CLI output."""

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from datetime import UTC, datetime
from pathlib import Path

SCRIPT = Path(__file__).with_name("summarize-events.py")
MIDNIGHT = int(datetime(2026, 9, 29, tzinfo=UTC).timestamp() * 1000)


def event(sequence=1, occurred_at=MIDNIGHT, kind="opened", **changes):
    return {
        "format_version": 1,
        "sequence": sequence,
        "occurred_at": occurred_at,
        "entry_id": "private-message-identity",
        "kind": kind,
        **changes,
    }


def encode(events):
    return b"".join(json.dumps(value).encode() + b"\n" for value in events)


class EventSummaryTests(unittest.TestCase):
    def run_summary(self, data, *args):
        with tempfile.TemporaryDirectory(prefix="heed-summary-") as temporary:
            path = Path(temporary) / "private-profile-events.jsonl"
            path.write_bytes(data)
            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(path), *args],
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(path.read_bytes(), data, "summary modified its source")
            return result

    def report(self, data, *args):
        result = self.run_summary(data, *args)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        return json.loads(result.stdout)

    def test_counts_gaps_clock_change_and_no_identifiers(self):
        data = encode(
            [
                event(5, kind="shown"),
                event(8, MIDNIGHT - 1),
                event(9, kind="priority_up"),
                event(11, kind="priority_down"),
            ]
        )
        report = self.report(data)
        self.assertEqual(report["records"], 4)
        self.assertEqual(
            report["counts"], dict.fromkeys(["shown", "opened", "priority_up", "priority_down"], 1)
        )
        self.assertEqual((report["first_sequence"], report["last_sequence"]), (5, 11))
        self.assertEqual(report["dates_with_events"], 2)
        self.assertEqual(report["dates_with_opened"], 1)
        self.assertEqual(report["timestamp_regressions"], 1)
        self.assertEqual(report["source_sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(report["provenance"], "not_determined")
        serialized = json.dumps(report)
        self.assertNotIn("private", serialized)
        self.assertNotIn("entry_id", serialized)
        self.assertNotIn("occurred_at", serialized)

    def test_fixed_offset_groups_calendar_days(self):
        data = encode([event(1, MIDNIGHT - 1), event(2, MIDNIGHT)])
        utc = self.report(data)
        local = self.report(data, "--utc-offset", "+08:00")
        self.assertEqual(utc["dates_with_opened"], 2)
        self.assertEqual(local["dates_with_opened"], 1)
        self.assertEqual(local["daily"][0]["date"], "2026-09-29")
        self.assertEqual(local["utc_offset"], "+08:00")
        west = self.report(data, "--utc-offset=-05:30")
        self.assertEqual(west["daily"][0]["date"], "2026-09-28")

    def test_empty_file_is_zero_evidence(self):
        report = self.report(b"")
        self.assertEqual(report["records"], 0)
        self.assertIsNone(report["first_sequence"])
        self.assertIsNone(report["last_sequence"])
        self.assertEqual(report["daily"], [])
        self.assertEqual(report["provenance"], "not_determined")

    def test_rejects_invalid_suffix_without_partial_report_or_content_leak(self):
        invalid = [
            event(1),
            event(0),
            event(-1),
            event(True),
            event(2**63),
            event(1.5),
            event(2, format_version=True),
            event(2, format_version=2),
            event(2, occurred_at=True),
            event(2, occurred_at="private-value"),
            event(2, occurred_at=2**63 - 1),
            event(2, occurred_at=None),
            event(2, entry_id=""),
            event(2, entry_id={"private-value": 1}),
            event(2, kind="private-value"),
            event(2, kind=["opened"]),
            event(2, subject="private-value"),
            ["private-value"],
            {key: value for key, value in event(2).items() if key != "kind"},
        ]
        for value in invalid:
            with self.subTest(value=value):
                result = self.run_summary(encode([event(), value]))
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, "")
                self.assertIn("line 2:", result.stderr)
                self.assertNotIn("private", result.stderr)
                self.assertNotIn("Traceback", result.stderr)

    def test_duplicate_fields_malformed_utf8_blank_and_truncated_lines(self):
        for suffix in [
            b'{"sequence":2,"sequence":3}\n',
            b"\xff\n",
            b"\n",
            b'{"private-secret":',
            b"[" * 2000,
            b"9" * 5000,
            b"x" * 16385,
        ]:
            with self.subTest(suffix=suffix[:40]):
                result = self.run_summary(encode([event()]) + suffix)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, "")
                self.assertIn("line 2:", result.stderr)
                self.assertNotIn("private", result.stderr)

    def test_crlf_and_no_final_newline_keep_exact_file_hash(self):
        data = encode([event(1), event(2)]).replace(b"\n", b"\r\n").rstrip()
        report = self.report(data)
        self.assertEqual(report["records"], 2)
        self.assertEqual(report["source_sha256"], hashlib.sha256(data).hexdigest())

    def test_repeated_full_exports_cannot_inflate_counts(self):
        data = encode([event(1), event(3)])
        result = self.run_summary(data + data)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn("strictly increase", result.stderr)

    def test_invalid_offsets_are_rejected(self):
        for offset in ["Asia/Shanghai", "+24:00", "+14:01", "+08:60", "08:00"]:
            with self.subTest(offset=offset):
                result = self.run_summary(b"", "--utc-offset", offset)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")

    def test_missing_file_has_no_report(self):
        with tempfile.TemporaryDirectory(prefix="heed-summary-missing-") as temporary:
            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(Path(temporary) / "missing")],
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, "")
            self.assertNotIn(temporary, result.stderr)


if __name__ == "__main__":
    unittest.main()
