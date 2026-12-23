#!/usr/bin/env python3
"""Reject incomplete/misattributed native trees; no Windows or UI access here."""

import copy
import json
import unittest
from pathlib import Path

from windows_accessibility_state import validate_accessibility

FIXTURE = json.loads(
    (Path(__file__).parent / "fixtures/windows-uia.json").read_text(encoding="utf-8")
)


class NativeTreeChecks(unittest.TestCase):
    def setUp(self):
        self.report = copy.deepcopy(FIXTURE)

    def tree(self, name):
        return next(o["tree"] for o in self.report["native_accessibility"] if o["name"] == name)

    def node(self, stage, identity):
        return next(n for n in self.tree(stage)["nodes"] if n["automation_id"] == identity)

    def test_real_native_observations_pass(self):
        result = validate_accessibility(self.report)
        self.assertEqual(result["observed_window_dpi"], [96])
        self.assertFalse(result["screen_reader_speech_tested"])

    def test_missing_duplicate_or_cold_tree_is_rejected(self):
        for mutation in ["missing", "duplicate", "cold", "truncated"]:
            with self.subTest(mutation=mutation):
                self.setUp()
                if mutation == "missing":
                    self.report["native_accessibility"].pop()
                elif mutation == "duplicate":
                    self.report["native_accessibility"][-1] = self.report["native_accessibility"][0]
                elif mutation == "cold":
                    self.tree("tools-light")["document_ready"] = False
                else:
                    self.tree("tools-light")["traversal_complete"] = False
                with self.assertRaises(AssertionError):
                    validate_accessibility(self.report)

    def test_wrong_owner_or_reopen_identity_is_rejected(self):
        for field in ["desktop_pid", "root_process_id"]:
            self.setUp()
            self.tree("reopened")[field] = self.report["process_observations"][0]["desktop_pid"]
            with self.assertRaises(AssertionError):
                validate_accessibility(self.report)

    def test_missing_label_wrong_role_or_disabled_search_is_rejected(self):
        for field, value in [
            ("name", ""),
            ("control_type", "ControlType.Text"),
            ("enabled", False),
            ("offscreen", True),
        ]:
            self.setUp()
            self.node("reader-dark", "search-input")[field] = value
            with self.assertRaises(AssertionError):
                validate_accessibility(self.report)

    def test_password_semantics_and_focus_are_required(self):
        for field in ["password", "focused"]:
            self.setUp()
            self.node("password-empty", "replacement-password")[field] = False
            with self.assertRaises(AssertionError):
                validate_accessibility(self.report)

    def test_modal_background_or_wrong_parent_is_rejected(self):
        self.node("password-empty", "password-title")["automation_id"] = "search-input"
        with self.assertRaises(AssertionError):
            validate_accessibility(self.report)
        self.setUp()
        self.node("password-empty", "replacement-password")["parent"] = 0
        with self.assertRaises(AssertionError):
            validate_accessibility(self.report)

    def test_pending_status_or_cache_text_cannot_disappear(self):
        for fragment in ["已在本地保存", "Cached package restore body"]:
            self.setUp()
            for node in self.tree("reopened")["nodes"]:
                if fragment in node["name"]:
                    node["name"] = ""
            with self.assertRaises(AssertionError):
                validate_accessibility(self.report)

    def test_nonfinite_or_mismatched_geometry_is_rejected(self):
        self.node("reader-dark", "search-input")["rectangle"][0] = float("inf")
        with self.assertRaises(AssertionError):
            validate_accessibility(self.report)
        self.setUp()
        self.tree("reader-dark")["client_pixels"][0] += 100
        with self.assertRaises(AssertionError):
            validate_accessibility(self.report)

    def test_password_value_collection_is_rejected(self):
        self.node("password-empty", "replacement-password")["value"] = "unexpected"
        with self.assertRaises(AssertionError):
            validate_accessibility(self.report)


if __name__ == "__main__":
    unittest.main()
