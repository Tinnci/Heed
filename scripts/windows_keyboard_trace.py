"""Independent modal-segment transcript checks. No input, CDP or database access.

This is an A5/A6 building block, NOT the native scenario acceptance validator.
The caller must obtain the run/host/reader identity independently. Matching JSON
cannot prove isolation or that a producer recorded every real action. The future
runner must bind this segment to the six event checkpoints and native execution.
"""

import hashlib
import json
import re
from datetime import datetime
from pathlib import Path

from windows_event_stage_state import require, unique_object

CONTROLS = ("tools-close", "theme-select", "export-button", "password-button")
SEGMENTS = ("tools-cycle", "maintenance", "password", "sync-details", "reader-details")


def same(actual, expected, message):
    # Python equality treats True == 1 and 1 == 1.0. Evidence must not.
    require(
        json.dumps(actual, sort_keys=True, allow_nan=False)
        == json.dumps(expected, sort_keys=True, allow_nan=False),
        message,
    )


def integer(value, message, *, minimum=0):
    require(type(value) is int and value >= minimum, message)
    return value


def utc_ticks(created):
    """Preserve .NET's seventh fractional digit (datetime alone loses it)."""
    require(type(created) is str, "missing host creation time")
    match = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d{1,7}))?(?:Z|\+00:00)", created)
    require(match is not None, "host creation time must be UTC")
    delta = datetime.fromisoformat(match[1]) - datetime(1, 1, 1)
    return (delta.days * 86400 + delta.seconds) * 10000000 + int((match[2] or "").ljust(7, "0"))


def read_record(directory, name, digest):
    file = directory / name
    require(file.resolve() == file and file.is_file(), "missing or redirected batch artifact")
    require(file.stat().st_size <= 65536, "batch artifact too large")
    raw = file.read_bytes()
    require(hashlib.sha256(raw).hexdigest() == digest, "batch artifact hash differs")
    return json.loads(raw, object_pairs_hook=unique_object)


def check_helper(process, key, host, window):
    require(type(process) is dict, "missing process result")
    require(
        process.get("passed") is True
        and process.get("state_known") is True
        and process.get("stage") == "helper-result",
        "helper process failed or unknown",
    )
    same(process.get("exit_code"), 0, "helper exit failed")
    require(
        type(process.get("stdout")) is str and type(process.get("stderr")) is str,
        "missing raw helper output",
    )
    helper = json.loads(process["stdout"], object_pairs_hook=unique_object)
    require(type(helper) is dict, "invalid helper result")
    same(helper, process.get("helper"), "parsed helper differs from raw stdout")
    expected = {
        "Method": "SendInput",
        "Key": key,
        "Stage": "complete",
        "Error": None,
        "Passed": True,
        "StateKnown": True,
        "Requested": 4 if key == "ShiftTab" else 2,
        "Calls": 1,
        "ReleaseRequested": 0,
        "Sent": 4 if key == "ShiftTab" else 2,
        "Released": None,
        "Win32Error": 0,
        "ReleaseError": None,
        "BeforeRelease": None,
        "AfterRelease": None,
    }
    require(set(helper) == set(expected) | {"Before", "After"}, "missing or unknown helper fields")
    for field, value in expected.items():
        same(helper[field], value, "helper " + field + " differs")
    for phase in ("Before", "After"):
        observation = helper[phase]
        require(type(observation) is dict, "missing helper observation")
        observed_window = integer(observation.get("Window"), "invalid HWND", minimum=1)
        if window is None:
            window = observed_window
        expected = {
            "Marker": True,
            "Alive": True,
            "WindowValid": True,
            "InputDesktop": True,
            "Path": host["ExecutablePath"],
            "Pid": host["ProcessId"],
            "Owner": host["ProcessId"],
            "CreatedTicks": utc_ticks(host["Created"]),
            "Window": window,
            "Foreground": window,
        }
        same(observation, expected, "helper identity/owner/foreground differs")
    return window


def ui_state(
    focus, *, dialog=None, reader_details=True, sync_details=False, target_id, reader_sha256
):
    """Expected synthetic modal state. This function does not observe the UI."""
    return {
        "focus": {"target": focus, "dialog": dialog},
        "dialogs": [dialog] if dialog else [],
        "tools_controls": list(CONTROLS) if dialog == "tools-dialog" else [],
        "query": "restore",
        "selected": target_id,
        "rows": [target_id],
        "reader": {"visible": True, "sha256": reader_sha256},
        "details": {"reader": reader_details, "sync": sync_details},
        "password_empty": True,
    }


class ModalTrace:
    def __init__(self, artifacts, run_id, host, target_id, reader_sha256):
        self.artifacts, self.run_id, self.host = artifacts, run_id, host
        self.target_id, self.reader_sha256 = target_id, reader_sha256
        self.sequence, self.window, self.files = 0, None, []

    def state(self, focus, **kwargs):
        return ui_state(focus, target_id=self.target_id, reader_sha256=self.reader_sha256, **kwargs)

    def action(self, actions, step, key, before, after):
        require(actions, "missing step: " + step)
        action = actions.pop(0)
        require(type(action) is dict, "invalid action")
        name = f"native-batch-{self.sequence:03d}.json"
        expected = {
            "sequence": self.sequence,
            "step": step,
            "key": key,
            "method": "SendInput",
            "artifact": name,
            "before": before,
            "after": after,
        }
        require(set(action) == set(expected) | {"sha256"}, "missing/unknown action fields")
        for field, value in expected.items():
            same(action[field], value, "step " + step + ": " + field + " differs")
        record = read_record(self.artifacts, name, action["sha256"])
        require(
            type(record) is dict and set(record) == {"request", "process"}, "invalid batch record"
        )
        request = {
            "run_id": self.run_id,
            "sequence": self.sequence,
            "step": step,
            "key": key,
            "host": self.host,
        }
        same(record["request"], request, "batch request not linked to run/step/host")
        self.window = check_helper(record["process"], key, self.host, self.window)
        self.sequence += 1
        self.files.append(name)

    def segment(self, segment, name, previous):
        require(
            type(segment) is dict and set(segment) == {"name", "anchor", "actions"},
            "invalid segment",
        )
        require(segment["name"] == name, "missing, duplicate or reordered segment")
        focus = {
            "sync-details": "shell-sync-trigger",
            "reader-details": "reader-details-trigger",
        }.get(name, "tools-button")
        selector = ".shell-sync-trigger" if name == "sync-details" else "#" + focus
        start = self.state(focus)
        # Pointer anchors are declared *between* segments only. Native actions
        # within a segment must chain exactly; no focus/click/key repair slots.
        same(
            segment["anchor"],
            {"method": "CDP-pointer", "selector": selector, "before": previous, "after": start},
            "invalid pointer anchor or changed business state",
        )
        require(
            type(segment["actions"]) is list and 0 < len(segment["actions"]) <= 10,
            "unbounded or empty segment",
        )
        return list(segment["actions"]), start


def validate_modal_trace(
    artifacts, trace, *, run_id, host, target_id, reader_sha256, owners_exited, cleanup
):
    """Validate only the post-search modal segment; never certify native input.

    artifacts is a dedicated directory containing the immutable per-batch records.
    host is the independently verified native_processes.host for this visit, not
    a host selected from the transcript. Cleanup is supplied by the owner runner.
    No event/database result is accepted as a substitute for future integration.
    """
    require(owners_exited is True, "independent owner exit confirmation required")
    require(type(cleanup) is dict, "cleanup missing")
    for field in ("passed", "no_owned_processes", "no_debug_listeners", "root_removed"):
        require(cleanup.get(field) is True, "scenario/cleanup failed")
    same(cleanup.get("failures"), [], "scenario failures remain")
    require(type(run_id) is str and re.fullmatch(r"[a-zA-Z0-9-]{1,80}", run_id), "invalid run id")
    require(type(host) is dict, "host missing")
    integer(host.get("ProcessId"), "invalid host PID", minimum=1)
    utc_ticks(host.get("Created"))
    require(
        type(host.get("ExecutablePath")) is str and bool(host["ExecutablePath"]),
        "missing host path",
    )
    require(type(target_id) is str and bool(target_id), "missing selected target")
    require(
        type(reader_sha256) is str and re.fullmatch("[0-9a-f]{64}", reader_sha256),
        "missing reader fingerprint",
    )
    artifacts = Path(artifacts)
    require(
        artifacts.is_absolute() and artifacts.resolve() == artifacts,
        "artifact directory redirected",
    )
    require(
        type(trace) is dict
        and set(trace)
        == {"format_version", "scope", "input", "run_id", "host", "initial", "segments"},
        "invalid modal trace",
    )
    same(trace["format_version"], 1, "unsupported trace version")
    same(trace["scope"], "post-search-modals", "not a modal segment")
    same(trace["input"], "SendInput", "CDP cannot certify native batches")
    same(trace["run_id"], run_id, "wrong run")
    same(trace["host"], host, "wrong host visit")
    require(
        type(trace["segments"]) is list and len(trace["segments"]) == len(SEGMENTS),
        "missing modal segment",
    )
    check = ModalTrace(artifacts, run_id, host, target_id, reader_sha256)
    previous = check.state("reader-details-trigger")
    same(trace["initial"], previous, "invalid modal initial state")
    order = None
    for segment, name in zip(trace["segments"], SEGMENTS, strict=True):
        actions, start = check.segment(segment, name, previous)
        if name in ("tools-cycle", "maintenance", "password"):
            opened = check.state("tools-close", dialog="tools-dialog")
            check.action(actions, name + "/open-tools", "Enter", start, opened)
            current = opened
            if name == "tools-cycle":
                # Learn only the observed forward traversal order. Every current
                # available control must occur exactly once before returning.
                require(len(actions) == 9, "missing or padded tools cycle")
                order = [a.get("after", {}).get("focus", {}).get("target") for a in actions[:4]]
                require(all(type(value) is str for value in order), "empty/unknown tools focus")
                require(
                    sorted(order) == sorted(CONTROLS) and order[-1] == "tools-close",
                    "cycle misses, repeats or leaves controls",
                )
                reverse = list(reversed(["tools-close"] + order[:-1]))
                for direction, key, targets in [
                    ("forward", "Tab", order),
                    ("reverse", "ShiftTab", reverse),
                ]:
                    for index, target in enumerate(targets, 1):
                        after = check.state(target, dialog="tools-dialog")
                        check.action(
                            actions, f"tools-cycle/{direction}-{index}", key, current, after
                        )
                        current = after
                previous = check.state("tools-button")
                check.action(actions, "tools-cycle/dismiss", "Escape", current, previous)
            else:
                target = "export-button" if name == "maintenance" else "password-button"
                for index, focus in enumerate(order[: order.index(target) + 1], 1):
                    after = check.state(focus, dialog="tools-dialog")
                    check.action(actions, f"{name}/target-{index}", "Tab", current, after)
                    current = after
                dialog, focus = (
                    ("export-dialog", "export-close")
                    if name == "maintenance"
                    else ("password-dialog", "replacement-password")
                )
                after = check.state(focus, dialog=dialog)
                check.action(actions, name + "/handoff", "Enter", current, after)
                previous = check.state("tools-button")
                check.action(actions, name + "/dismiss", "Escape", after, previous)
        elif name == "sync-details":
            opened = check.state("shell-sync-trigger", sync_details=True)
            check.action(actions, name + "/open", "Enter", start, opened)
            previous = start
            check.action(actions, name + "/dismiss", "Escape", opened, previous)
        else:
            previous = check.state("reader-details-trigger", reader_details=False)
            check.action(actions, name + "/dismiss", "Escape", start, previous)
        require(not actions, "extra unlinked actions")
    same(
        sorted(p.name for p in artifacts.glob("native-batch-*.json")),
        check.files,
        "extra or missing batch artifacts",
    )
    return {
        "modal_trace_validated": True,
        "native_key_batches_checked": check.sequence,
        "native_keyboard_validated": False,
        "event_correlation_validated": False,
        "scope": "post-search-modals-only",
    }
