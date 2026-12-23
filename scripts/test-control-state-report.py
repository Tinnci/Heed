#!/usr/bin/env python3
"""Reject incomplete state-matrix evidence; no GUI or real mailbox access."""

import copy
import subprocess
import sys
import unittest
from pathlib import Path

from control_states import STATES, THEMES, ZOOMS, validate


def complete():
    return {
        "cells": [
            dict(
                id=f"z{int(z * 100)}-{theme}",
                states=[
                    dict(selector=selector, state=state)
                    for selector in ["#search-input", "#more-button"]
                    for state in STATES
                ]
                + [dict(selector="#search-input", state="text")],
                pagination=[
                    "space:125:hidden",
                    "query:1:hidden",
                    "enter:125:hidden",
                    "reset:100:enabled",
                ],
                durable_before={"opened": 0, "operations": 0},
                durable_after={"opened": 0, "operations": 0},
            )
            for z in ZOOMS
            for theme in THEMES
        ]
    }


class MatrixTests(unittest.TestCase):
    def test_unsupported_scope_rejected_before_gui_startup(self):
        runner = Path(__file__).with_name("test-control-states.py")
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
            self.assertIn("this state matrix", result.stderr)

    def test_complete_evidence(self):
        validate(complete())

    def test_missing_duplicate_and_unknown_cell(self):
        for change in ["missing", "duplicate", "unknown"]:
            report = complete()
            if change == "missing":
                report["cells"].pop()
            if change == "duplicate":
                report["cells"][-1] = copy.deepcopy(report["cells"][0])
            if change == "unknown":
                report["cells"][-1]["id"] = "z300-dark"
            with self.assertRaises(AssertionError):
                validate(report)

    def test_missing_duplicate_and_unknown_state(self):
        for change in ["missing", "duplicate", "unknown"]:
            report = complete()
            states = report["cells"][0]["states"]
            if change == "missing":
                states.pop()
            if change == "duplicate":
                states[-1] = copy.deepcopy(states[0])
            if change == "unknown":
                states[-1]["state"] = "unsupported"
            with self.assertRaises(AssertionError):
                validate(report)

    def test_missing_behavior_or_unexpected_mail_mutation(self):
        report = complete()
        report["cells"][0]["pagination"].pop()
        with self.assertRaises(AssertionError):
            validate(report)
        for key in ["opened", "operations"]:
            report = complete()
            report["cells"][-1]["durable_after"][key] = 1
            with self.assertRaises(AssertionError):
                validate(report)


if __name__ == "__main__":
    unittest.main()
