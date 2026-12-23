#!/usr/bin/env python3
"""Actual core event/backup data with controlled GUI reports; no keyboard input."""

import argparse
import hashlib
import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from script_modules import load_script
from windows_event_stage_state import STAGES, validate_event_stages

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")
parser = argparse.ArgumentParser()
parser.add_argument("--core", type=Path, default=ROOT / "target/debug/heed-core")
args = parser.parse_args()


class EventStateChecks(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="heed-event-state-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.profile = self.root / "Heed profile 资料"
        self.artifacts = self.root / "artifacts"
        self.artifacts.mkdir()
        self.profile.mkdir()
        (self.profile / "exports").mkdir()
        self.database = self.profile / "heed.db"
        cli.run_core_command(
            args.core,
            "sync-fixture",
            self.database,
            ROOT / "scripts/fixtures/profile-switch-primary.json",
        )
        hosts = [
            {
                "ProcessId": pid,
                "Created": f"2026-09-30T12:00:0{i}Z",
                "ExecutablePath": str(self.root / "heed-desktop.exe"),
            }
            for i, pid in enumerate([100, 200])
        ]
        self.gui = {
            "passed": True,
            "scenario": "event-stages",
            "no_owned_processes": True,
            "no_debug_listeners": True,
            "normal_close_validated": True,
            "normal_closes": [
                {
                    "desktop_pid": h["ProcessId"],
                    "exited": True,
                    "request": {"requested": True, "forced": False},
                }
                for h in hosts
            ],
            "process_observations": [
                {"profile_directory": str(self.profile), "native_processes": {"host": h}}
                for h in hosts
            ],
        }
        core = cli.Core(args.core, self.database, None)
        try:
            ids = [m["id"] for m in core.call("list_messages")["items"]]
            self.target = ids[0]
            core.call("record_interaction", {"entry_id": self.target, "kind": "shown"})
            stages = []
            for i, name in enumerate(STAGES):
                if i in (2, 5):
                    core.call("get_message", {"id": self.target})
                    core.call("record_interaction", {"entry_id": self.target, "kind": "opened"})
                if i == 3:
                    core.call(
                        "set_seen",
                        {"entry_id": self.target, "command_id": "event-state", "seen": True},
                    )
                    self.gui["backup"] = core.call("backup_database")["backup"]
                if i == 4:
                    core.close()
                    core = cli.Core(args.core, self.database, None)
                    core.call("record_interaction", {"entry_id": ids[1], "kind": "shown"})
                events = core.call("export_interactions")["items"]
                raw = "".join(json.dumps(e) + "\n" for e in events).encode()
                source = self.profile / f"exports/events-stage-{i}.jsonl"
                source.write_bytes(raw)
                artifact = f"event-stage-{i}-{name}.jsonl"
                (self.artifacts / artifact).write_bytes(raw)
                host = hosts[0 if i < 4 else 1]
                stages.append(
                    {
                        "sequence": i,
                        "name": name,
                        "method": "export_events",
                        "process_observation": 0 if i < 4 else 1,
                        "host": {
                            "pid": host["ProcessId"],
                            "created": host["Created"],
                            "path": host["ExecutablePath"],
                        },
                        "artifact": artifact,
                        "receipt": {"path": str(source), "count": len(events)},
                        "sha256": hashlib.sha256(raw).hexdigest(),
                        "ui": {
                            "selected": None if i in (0, 1, 4) else self.target,
                            "query": "restore" if i == 3 else "",
                            "focus": (
                                "search-input",
                                "message:" + self.target,
                                "reader-body",
                                "tools-button",
                                "",
                                "",
                            )[i],
                            "dialogs": [],
                            "rows": [self.target] if i == 3 else ids,
                        },
                    }
                )
                if i == 3:
                    manual = self.profile / "exports/events-maintenance.jsonl"
                    manual.write_bytes(raw)
                    self.gui["export"] = str(manual)
            self.gui["event_stages"] = {
                "format_version": 1,
                "input": "CDP",
                "target_id": self.target,
                "stages": stages,
            }
            self.gui["event_navigation"] = [
                {"sequence": i, "key": key, "method": "CDP", "focus": focus, "selected": None}
                for i, (key, focus) in enumerate(
                    zip(
                        ["Tab", "Tab", "ShiftTab", "Tab"],
                        [
                            "search-submit",
                            "message:" + self.target,
                            "search-submit",
                            "message:" + self.target,
                        ],
                        strict=True,
                    )
                )
            ]
        finally:
            core.close()

    def validate(self):
        return validate_event_stages(self.root, self.artifacts, self.gui, owners_exited=True)

    def rewrite(self, index, edit):
        stage = self.gui["event_stages"]["stages"][index]
        events = [
            json.loads(s) for s in (self.artifacts / stage["artifact"]).read_text().splitlines()
        ]
        edit(events)
        raw = "".join(json.dumps(e) + "\n" for e in events).encode()
        (self.artifacts / stage["artifact"]).write_bytes(raw)
        Path(stage["receipt"]["path"]).write_bytes(raw)
        stage["receipt"]["count"] = len(events)
        stage["sha256"] = hashlib.sha256(raw).hexdigest()

    def test_real_core_stage_exports_backup_and_reopen_events(self):
        result = self.validate()
        self.assertEqual(result["event_opened_counts"], [0, 0, 1, 1, 1, 2])
        self.assertEqual(result["final_opened_count"], 2)
        self.assertIs(result["native_keyboard_validated"], False)

    def test_owner_exit_is_required_before_any_sqlite_read(self):
        with patch(
            "windows_event_stage_state.sqlite3.connect", side_effect=AssertionError("must not open")
        ):
            with self.assertRaisesRegex(ValueError, "owner exit"):
                validate_event_stages(self.root, self.artifacts, self.gui, owners_exited=False)
            self.gui["no_owned_processes"] = "true"
            with self.assertRaisesRegex(ValueError, "cleanup"):
                self.validate()

    def test_cleanup_failure_and_fake_normal_close_rejected(self):
        original = deepcopy(self.gui)
        for key in ["passed", "no_owned_processes", "no_debug_listeners", "normal_close_validated"]:
            for value in [False, "false", 1]:
                self.gui = deepcopy(original)
                self.gui[key] = value
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    self.validate()
        for field, value in [("exited", "true"), ("desktop_pid", 201)]:
            self.gui = deepcopy(original)
            self.gui["normal_closes"][1][field] = value
            with self.assertRaises(ValueError):
                self.validate()

    def test_missing_duplicate_reordered_or_unlinked_stages(self):
        original = deepcopy(self.gui)
        for kind in ["missing", "duplicate", "reverse", "artifact", "reused-export"]:
            self.gui = deepcopy(original)
            stages = self.gui["event_stages"]["stages"]
            if kind == "missing":
                stages.pop()
            elif kind == "duplicate":
                stages[1] = deepcopy(stages[0])
            elif kind == "reverse":
                stages.reverse()
            elif kind == "artifact":
                stages[1]["artifact"] = stages[0]["artifact"]
            else:
                stages[1]["receipt"] = deepcopy(stages[0]["receipt"])
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                self.validate()

    def test_wrong_time_pid_method_and_host_visit(self):
        original = deepcopy(self.gui)
        for field, value in [("created", "old"), ("pid", 101), ("path", "foreign.exe")]:
            self.gui = deepcopy(original)
            self.gui["event_stages"]["stages"][2]["host"][field] = value
            with self.assertRaises(ValueError):
                self.validate()
        for field, value in [("process_observation", 1), ("method", "sqlite"), ("sequence", 2.0)]:
            self.gui = deepcopy(original)
            self.gui["event_stages"]["stages"][2][field] = value
            with self.assertRaises(ValueError):
                self.validate()

    def test_cdp_cannot_be_relabelled_as_native_acceptance(self):
        self.gui["event_stages"]["input"] = "SendInput"
        with self.assertRaises(ValueError):
            self.validate()

    def test_navigation_body_focus_reorder_and_padding_rejected(self):
        original = deepcopy(self.gui["event_navigation"])
        for kind in ["body", "reverse", "padding", "boolean", "selected"]:
            self.gui["event_navigation"] = deepcopy(original)
            nav = self.gui["event_navigation"]
            if kind == "body":
                nav[1]["focus"] = ""
            elif kind == "reverse":
                nav.reverse()
            elif kind == "padding":
                nav.append(deepcopy(nav[0]))
            elif kind == "boolean":
                nav[1]["sequence"] = True
            else:
                nav[1]["selected"] = self.target
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                self.validate()

    def test_checkpoint_query_selection_or_dialog_change_rejected(self):
        original = deepcopy(self.gui)
        for field, value in [
            ("query", ""),
            ("selected", None),
            ("dialogs", ["tools-dialog"]),
            ("rows", [self.target, "other"]),
        ]:
            self.gui = deepcopy(original)
            self.gui["event_stages"]["stages"][3]["ui"][field] = value
            with self.assertRaises(ValueError):
                self.validate()

    def test_navigation_open_is_rejected_even_with_valid_hash_and_count(self):
        self.rewrite(
            1,
            lambda events: events.append(
                {
                    "format_version": 1,
                    "sequence": 2,
                    "occurred_at": 1,
                    "entry_id": self.target,
                    "kind": "opened",
                }
            ),
        )
        with self.assertRaisesRegex(ValueError, "opened count"):
            self.validate()

    def test_changed_first_event_time_does_not_pass_matching_counts(self):
        self.rewrite(3, lambda events: events[1].update(occurred_at=events[1]["occurred_at"] + 1))
        with self.assertRaisesRegex(ValueError, "history missing"):
            self.validate()

    def test_foreign_entry_identity_rejected(self):
        self.rewrite(2, lambda events: events[1].update(entry_id="foreign"))
        with self.assertRaisesRegex(ValueError, "wrong message"):
            self.validate()

    def test_hash_tampering_and_boolean_receipt_rejected(self):
        stage = self.gui["event_stages"]["stages"][0]
        stage["receipt"]["count"] = True
        with self.assertRaisesRegex(ValueError, "count differs"):
            self.validate()
        stage["receipt"]["count"] = 1
        stage["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "bytes changed"):
            self.validate()

    def test_outside_profile_and_partial_export_rejected(self):
        stage = self.gui["event_stages"]["stages"][0]
        for source in [
            str(self.root / "events-external.jsonl"),
            str(self.profile / "exports/events-x.jsonl.part"),
        ]:
            stage["receipt"]["path"] = source
            with self.assertRaises(ValueError):
                self.validate()

    def test_final_database_extra_open_is_not_hidden_by_first_export(self):
        core = cli.Core(args.core, self.database, None)
        try:
            core.call("record_interaction", {"entry_id": self.target, "kind": "opened"})
        finally:
            core.close()
        with self.assertRaisesRegex(ValueError, "opened count"):
            self.validate()

    def test_final_database_missing_or_changed_original_event(self):
        with closing(sqlite3.connect(self.database)) as connection:
            connection.execute(
                "UPDATE interaction_events SET occurred_at=occurred_at+1 WHERE kind=?", ("opened",)
            )
            connection.commit()
        with self.assertRaisesRegex(ValueError, "history missing"):
            self.validate()

    def test_duplicate_event_fields_and_noninteger_sequence_rejected(self):
        for raw in [
            b'{"sequence":1,"sequence":2}\n',
            b'{"format_version":1,"sequence":true,"occurred_at":1,"entry_id":"x","kind":"shown"}\n',
        ]:
            (self.artifacts / self.gui["event_stages"]["stages"][0]["artifact"]).write_bytes(raw)
            with self.assertRaises(ValueError):
                self.validate()


if __name__ == "__main__":
    unittest.main(argv=[__file__])
