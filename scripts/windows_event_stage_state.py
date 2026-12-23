"""Independent event checkpoint validation. CDP coverage, not native input approval.

Call only after the runner independently confirms all profile owners have exited.
Live checkpoints use supported exports; SQLite is opened here only for final state.
"""

import hashlib
import json
import re
import sqlite3
from contextlib import closing
from pathlib import Path

STAGES = (
    "before-navigation",
    "after-navigation",
    "after-first-open",
    "after-maintenance",
    "before-reopen-open",
    "after-reopen-open",
)
COUNTS = (0, 0, 1, 1, 1, 2)
FIELDS = {"format_version", "sequence", "occurred_at", "entry_id", "kind"}


def require(value, message):
    if not value:
        raise ValueError(message)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate event field")
        result[key] = value
    return result


def read_events(path):
    require(path.stat().st_size <= 1024 * 1024, "synthetic export too large")
    raw = path.read_bytes()
    events = []
    previous = 0
    for line in raw.decode("utf-8").splitlines():
        require(0 < len(line) <= 16384, "invalid event line")
        event = json.loads(line, object_pairs_hook=unique_object)
        require(type(event) is dict and set(event) == FIELDS, "event fields differ")
        require(
            type(event["format_version"]) is int and event["format_version"] == 1,
            "invalid format version",
        )
        require(
            type(event["sequence"]) is int and event["sequence"] > previous,
            "event sequence not increasing",
        )
        require(type(event["occurred_at"]) is int, "invalid event timestamp")
        require(
            type(event["entry_id"]) is str and bool(event["entry_id"]), "missing event identity"
        )
        require(event["kind"] in ("opened", "shown"), "unexpected event kind in synthetic scenario")
        previous = event["sequence"]
        events.append(event)
    return raw, events


def owned_export(value, profile):
    require(type(value) is str, "missing export path")
    path = Path(value.removeprefix("\\\\?\\"))
    require(
        path.is_absolute() and path.parent == profile / "exports", "export outside owned profile"
    )
    require(re.fullmatch(r"events-[\w-]+\.jsonl", path.name), "not a completed export")
    require(path.resolve() == path and path.is_file(), "export redirected or missing")
    return path


def prefix(older, newer):
    require(newer[: len(older)] == older, "event identity/sequence/time changed or history missing")


def opened(events, count, target):
    records = [event for event in events if event["kind"] == "opened"]
    require(len(records) == count, "unexpected opened count")
    require(all(event["entry_id"] == target for event in records), "opened wrong message")
    return records


def validate_event_stages(root, artifacts, gui, *, owners_exited):
    # Refuse before touching any file/database if lifecycle evidence is absent.
    require(owners_exited is True, "independent owner exit confirmation required")
    require(
        gui.get("passed") is True
        and gui.get("no_owned_processes") is True
        and gui.get("no_debug_listeners") is True,
        "GUI or cleanup failed",
    )
    require(gui.get("scenario") == "event-stages", "wrong event scenario")
    require(
        gui.get("normal_close_validated") is True and not gui.get("interruptions"),
        "normal close required",
    )
    visits, closes = gui.get("process_observations", []), gui.get("normal_closes", [])
    require(len(visits) == len(closes) == 2, "two distinct closed host visits required")
    hosts = [visit["native_processes"]["host"] for visit in visits]
    require(
        hosts[0]["ProcessId"] != hosts[1]["ProcessId"]
        or hosts[0]["Created"] != hosts[1]["Created"],
        "host visit reused",
    )
    for host, closed in zip(hosts, closes, strict=True):
        require(
            closed.get("desktop_pid") == host["ProcessId"]
            and closed.get("exited") is True
            and closed.get("request", {}).get("requested") is True
            and closed.get("request", {}).get("forced") is False,
            "host did not close normally",
        )
    state = gui["event_stages"]
    require(
        type(state.get("format_version")) is int
        and state["format_version"] == 1
        and state.get("input") == "CDP",
        "unsupported event evidence: CDP cannot certify native input",
    )
    target = state["target_id"]
    require(type(target) is str and bool(target), "missing target")
    stages = state["stages"]
    require(len(stages) == len(STAGES), "missing event stage")
    navigation = gui.get("event_navigation", [])
    require(len(navigation) == 4, "missing navigation observation")
    for i, (key, focus) in enumerate(
        zip(
            ("Tab", "Tab", "ShiftTab", "Tab"),
            ("search-submit", "message:" + target, "search-submit", "message:" + target),
            strict=True,
        )
    ):
        require(
            type(navigation[i].get("sequence")) is int
            and navigation[i]
            == {"sequence": i, "method": "CDP", "key": key, "focus": focus, "selected": None},
            "navigation observation differs",
        )
    profile = root / "Heed profile 资料"
    previous = []
    snapshots = []
    source_paths = set()
    initial_rows = stages[0]["ui"]["rows"]
    require(
        type(initial_rows) is list
        and len(initial_rows) == len(set(initial_rows)) == 2
        and initial_rows[0] == target,
        "invalid initial rows",
    )
    for i, (stage, name, count) in enumerate(zip(stages, STAGES, COUNTS, strict=True)):
        require(
            type(stage.get("sequence")) is int and stage["sequence"] == i and stage["name"] == name,
            "event stages reordered or duplicated",
        )
        require(stage["method"] == "export_events", "unsupported checkpoint method")
        visit = 0 if i < 4 else 1
        require(
            type(stage["process_observation"]) is int and stage["process_observation"] == visit,
            "wrong checkpoint host visit",
        )
        host = hosts[visit]
        require(
            stage["host"]
            == {
                "pid": host["ProcessId"],
                "created": host["Created"],
                "path": host["ExecutablePath"],
            },
            "checkpoint host changed",
        )
        require(visits[visit]["profile_directory"] == str(profile), "checkpoint profile changed")
        expected = f"event-stage-{i}-{name}.jsonl"
        require(stage["artifact"] == expected, "unlinked checkpoint artifact")
        artifact = artifacts / expected
        require(artifact.resolve() == artifact, "checkpoint artifact redirected")
        raw, events = read_events(artifact)
        require(hashlib.sha256(raw).hexdigest() == stage["sha256"], "checkpoint bytes changed")
        receipt = stage["receipt"]
        require(
            type(receipt.get("count")) is int and receipt["count"] == len(events),
            "checkpoint count differs",
        )
        source = owned_export(receipt["path"], profile)
        require(source not in source_paths, "checkpoint export reused")
        source_paths.add(source)
        require(source.read_bytes() == raw, "checkpoint differs from host export")
        prefix(previous, events)
        opened(events, count, target)
        selected = None if i in (0, 1, 4) else target
        query = "restore" if i == 3 else ""
        ui = stage["ui"]
        require(
            ui["selected"] == selected and ui["query"] == query and ui["dialogs"] == [],
            "checkpoint UI state differs",
        )
        require(ui["rows"] == ([target] if i == 3 else initial_rows), "checkpoint list differs")
        if i < 3:
            require(
                ui["focus"] == ("search-input", "message:" + target, "reader-body")[i],
                "navigation/open focus differs",
            )
        snapshots.append(events)
        previous = events
    # GUI's ordinary maintenance export remains independent of checkpoints.
    _, exported = read_events(owned_export(gui["export"], profile))
    opened(exported, 1, target)
    prefix(snapshots[2], exported)
    prefix(exported, snapshots[3])
    backup = Path(gui["backup"].removeprefix("\\\\?\\"))
    require(
        backup.is_absolute()
        and backup.parent == profile / "backups"
        and backup.resolve() == backup,
        "backup outside profile",
    )
    persistence = {}
    for label, database, count, earlier in (
        ("backup", backup, 1, snapshots[2]),
        ("final", profile / "heed.db", 2, snapshots[-1]),
    ):
        require(database.is_file(), "missing closed database")
        with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as connection:
            require(
                connection.execute("PRAGMA integrity_check").fetchone() == ("ok",),
                "database integrity failed",
            )
            rows = connection.execute(
                "SELECT sequence,occurred_at,entry_id,kind FROM interaction_events ORDER BY sequence"
            ).fetchall()
        saved = [
            dict(format_version=1, sequence=r[0], occurred_at=r[1], entry_id=r[2], kind=r[3])
            for r in rows
        ]
        prefix(earlier, saved)
        opened(saved, count, target)
        persistence[label] = saved
    return {
        "event_stages_validated": True,
        "event_opened_counts": list(COUNTS),
        "final_opened_count": 2,
        "event_persistence": persistence,
        "event_input": "CDP",
        "native_keyboard_validated": False,
    }
