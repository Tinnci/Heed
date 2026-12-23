#!/usr/bin/env python3
"""Regression checks for A1 evidence acceptance, using captured package reports."""

import copy
import json
import subprocess
import sys
import unittest
from pathlib import Path

from control_geometry import compare

EVIDENCE = Path(__file__).resolve().parents[1] / "docs/evidence/control-geometry/2026-09-30"


class GeometryTests(unittest.TestCase):
    def setUp(self):
        self.before = json.loads((EVIDENCE / "original/report.json").read_text())
        self.after = json.loads((EVIDENCE / "final/report.json").read_text())

    def rejected(self, change):
        report = copy.deepcopy(self.after)
        change(report)
        with self.assertRaises((AssertionError, KeyError)):
            compare(self.before, report)

    def test_captured_packages_match(self):
        self.assertEqual(len(compare(self.before, self.after)["pairs"]), 32)

    def test_wrong_package_and_failed_capture(self):
        self.rejected(lambda r: r.update(sha256=self.before["sha256"]))
        self.rejected(lambda r: r.update(passed=False))

    def test_missing_duplicate_cells_and_states(self):
        self.rejected(lambda r: r["cells"].pop())
        self.rejected(lambda r: r["cells"].__setitem__(-1, r["cells"][0]))
        self.rejected(lambda r: r["cells"][0]["states"].pop())
        self.rejected(lambda r: r["cells"][0]["states"].__setitem__(-1, r["cells"][0]["states"][0]))

    def test_geometry_change_or_omission(self):
        for mutate in [
            lambda c: c["box"].update(paddingLeft="11px"),
            lambda c: c["box"].pop("marginTop"),
            lambda c: c["rect"].update(width=c["rect"]["width"] + 0.01),
            lambda c: c["rect"].pop("bottom"),
            lambda c: c["rect"].update(x=float("nan")),
        ]:
            self.rejected(lambda r: mutate(r["cells"][0]["states"][0]["computed"]))

    def test_mismatched_state_and_scroll(self):
        for key, value in [
            ("value", "wrong"),
            ("scroll", {"x": 0, "y": 1}),
            ("focusVisible", True),
            ("placeholder", ""),
            ("rows", 125),
        ]:
            self.rejected(lambda r: r["cells"][0]["states"][0]["computed"].update({key: value}))
        self.rejected(lambda r: r["cells"][0]["durable_after"].update(opened=1))

    def test_wrong_native_scope_or_generation(self):
        for key, value in [
            ("zoom", 3),
            ("gtk_scale", 2),
            ("allocated_width", 720),
            ("generation", 2),
            ("run", "stale"),
        ]:
            self.rejected(lambda r: r["cells"][0]["native"].update({key: value}))

    def test_unsupported_cli_rejected(self):
        runner = Path(__file__).with_name("test-control-geometry.py")
        for args in [
            [],
            ["--zoom-audit", "before"],
            ["--zoom-audit", "after", "--zoom-widths", "720"],
            ["--zoom-audit", "after", "--gtk-scale", "2"],
        ]:
            result = subprocess.run(
                [sys.executable, str(runner), "unused.deb", *args],
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("this geometry matrix", result.stderr)


if __name__ == "__main__":
    unittest.main()
