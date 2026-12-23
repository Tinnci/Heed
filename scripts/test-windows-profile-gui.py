#!/usr/bin/env python3
"""Run a trusted portable package on a disposable Windows profile, without vault access."""

import argparse
import json
import ntpath
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from script_modules import load_script
from windows_accessibility_state import validate_accessibility
from windows_event_stage_state import validate_event_stages
from windows_profile_switch_state import validate_profile_switch

ROOT = Path(__file__).resolve().parent.parent
package_check = load_script("package_check", ROOT / "scripts/test-windows-package.py")


def validate_state(root, gui, profile_name="Heed profile 资料"):
    profile = root / profile_name
    # Core canonical Windows paths may have an extended prefix; these owned paths
    # are ordinary local drive paths, not UNC shares.
    backup = Path(gui["backup"].removeprefix("\\\\?\\"))
    exported = Path(gui["export"].removeprefix("\\\\?\\"))
    assert backup.parent == profile / "backups"
    assert exported.parent == profile / "exports"
    events = [json.loads(line) for line in exported.read_text(encoding="utf-8").splitlines()]
    assert sum(event["kind"] == "opened" for event in events) == 1, (
        "theme, metadata, search and maintenance must not open mail again"
    )
    assert all(
        set(e) == {"format_version", "sequence", "occurred_at", "entry_id", "kind"} for e in events
    )
    assert all(e["format_version"] == 1 for e in events)
    sequences = [e["sequence"] for e in events]
    assert sequences == sorted(set(sequences)), "export sequences must be strictly increasing"
    operations = []
    for database in [backup, profile / "heed.db"]:
        with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as connection:
            assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            rows = connection.execute(
                "SELECT o.id,o.command_id,o.entry_id,m.account_id,m.server_name,e.uidvalidity,e.uid,o.desired_state,o.status "
                "FROM operation_outbox o JOIN mailbox_entries e ON e.id=o.entry_id "
                "JOIN mailboxes m ON m.id=e.mailbox_id ORDER BY o.id"
            ).fetchall()
            assert len(rows) == 1 and rows[0][-2:] == ("seen", "pending")
            operations.append(rows)
            saved = connection.execute(
                "SELECT sequence,occurred_at,entry_id,kind FROM interaction_events ORDER BY sequence"
            ).fetchall()
            if database == profile / "heed.db":
                by_sequence = {row[0]: row[1:] for row in saved}
                assert all(
                    by_sequence[e["sequence"]] == (e["occurred_at"], e["entry_id"], e["kind"])
                    for e in events
                )
    assert operations[0] == operations[1], "pending complete identity changed across reopen"
    return {
        "backup_integrity": True,
        "same_pending_identity_after_reopen": True,
        "exported_events_preserved": len(events),
    }


def validate_persisted_state(root, gui, scenario):
    result = {}
    if scenario == "two-profiles":
        # Even mode=ro SQLite connections can create WAL/SHM files. Compare the
        # closed application's snapshots before any verifier opens a database.
        result.update(validate_profile_switch(root, gui))
    result.update(validate_state(root, gui))
    if scenario == "two-profiles":
        result["sibling_state"] = validate_state(root, gui["two_profiles"], "Heed sibling 资料")
    return result


SOURCES = [
    Path(__file__),
    *[
        ROOT / "scripts" / name
        for name in [
            "windows_event_stages.mjs",
            "windows_event_stage_state.py",
            "windows_profile_gui.mjs",
            "windows_profile_switch.mjs",
            "windows_profile_switch_state.py",
            "windows_setup_flow.mjs",
            "windows_password_flow.mjs",
            "windows_gui_cdp.mjs",
            "windows_gui_controls.mjs",
            "windows_gui_identity.mjs",
            "windows_gui_lifecycle.mjs",
            "windows-gui-close.ps1",
            "windows-gui-observe.ps1",
            "windows-gui-accessibility.ps1",
            "windows_accessibility_state.py",
            "test-windows-package.py",
            "script_modules.py",
            "heed-cli.py",
        ]
    ],
    ROOT / "core/tests/fixtures/package-mailbox.json",
]


def source_hashes():
    return {p.relative_to(ROOT).as_posix(): package_check.digest(p) for p in SOURCES}


def failure(report, phase, error):
    report["passed"] = False
    report["failures"].append(
        {
            "phase": phase,
            "error": f"{type(error).__name__}: {error}",
            "returncode": getattr(error, "returncode", None),
            "timed_out": isinstance(error, subprocess.TimeoutExpired),
            "timeout_seconds": getattr(error, "timeout", None),
        }
    )


def attempt(report, phase, action):
    try:
        return action()
    except Exception as error:
        failure(report, phase, error)
        return None


def same_path(actual, expected):
    return (
        isinstance(actual, str)
        and ntpath.isabs(actual)
        and ntpath.normcase(ntpath.normpath(actual))
        == ntpath.normcase(ntpath.normpath(str(expected)))
    )


def observe_owned(root):
    command = [
        "powershell.exe",
        "-NoProfile",
        "-NonInteractive",
        "-File",
        str(ROOT / "scripts/windows-gui-observe.ps1"),
        "-Root",
        str(root),
    ]
    result = subprocess.run(command, capture_output=True, timeout=20, check=True)
    processes = json.loads(result.stdout.decode("utf-8-sig"))["processes"]
    if not isinstance(processes, list):
        raise ValueError("native process query did not return an array")
    directories = [
        ntpath.join(str(root), name, "webview", "EBWebView")
        for name in ["Heed profile 资料", "Heed sibling 资料"]
    ]
    return [
        p
        for p in processes
        if any(
            same_path(p.get("ExecutablePath"), ntpath.join(str(root), name))
            for name in ["heed-desktop.exe", "heed-core.exe"]
        )
        or (
            p["Name"] == "msedgewebview2.exe"
            and any(
                arg.startswith("--user-data-dir=")
                and any(
                    same_path(arg[len("--user-data-dir=") :], directory)
                    for directory in directories
                )
                for arg in p.get("Arguments", [])
            )
        )
    ]


def cleanup_processes(root):
    for owned in observe_owned(root):
        # A PID alone is insufficient after its original process has exited.
        current = observe_owned(root)
        if any(
            p["ProcessId"] == owned["ProcessId"] and p["Created"] == owned["Created"]
            for p in current
        ):
            subprocess.run(
                ["taskkill.exe", "/PID", str(owned["ProcessId"]), "/T", "/F"],
                capture_output=True,
                timeout=20,
                check=True,
            )
    remaining = observe_owned(root)
    if remaining:
        raise RuntimeError("owned processes remain: " + str([p["ProcessId"] for p in remaining]))
    return True


def save_report(artifacts, report):
    try:
        (artifacts / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        return True
    except Exception as error:
        report["passed"] = False
        print(
            f"Final report could not be written: {type(error).__name__}: {error}", file=sys.stderr
        )
        return False


def finish_report(artifacts, report, hashes, ready, unavailable):
    """Verify runner inputs and publish the final result after scenario-owned cleanup."""
    report["source_hashes_after"] = attempt(report, "source_hashes_after", hashes)
    if report["source_hashes_after"] != report.get("source_hashes_before"):
        failure(
            report, "input_stability", RuntimeError("runner inputs changed or could not be read")
        )
    if ready:
        save_report(artifacts, report)
    else:
        print(unavailable, file=sys.stderr)
    print(json.dumps(report), flush=True)


def run(package, artifacts, expected_sha256, scenario="interruption"):
    report = {
        "format_version": 2,
        "passed": False,
        "phase": "prepare",
        "failures": [],
        "completed": [],
        "expected_package_sha256": expected_sha256,
        "scenario": scenario,
    }
    root = None
    process = None
    artifacts_ready = False
    try:
        artifacts.mkdir(parents=True, exist_ok=False)
        artifacts_ready = True
        report["source_hashes_before"] = source_hashes()
        report["phase"] = "package_trust"
        report["package_sha256"] = package_check.digest(package)
        assert len(expected_sha256) == 64 and report["package_sha256"] == expected_sha256.lower(), (
            "package does not match the externally verified SHA-256"
        )
        root = Path(tempfile.mkdtemp(prefix="heed-windows-profile-"))
        report["owned_root"] = str(root)
        report["phase"] = "extract"
        manifest = package_check.extract_portable(package, root)
        report["payload_hashes"] = manifest["files"]
        report["completed"].append("package")
        fixture = json.loads((ROOT / "core/tests/fixtures/package-mailbox.json").read_text())
        fixture["account_id"] = "heed-gui-" + uuid.uuid4().hex
        fixture["uidnext"] = 3
        fixture["entries"].append(
            {
                "uid": 2,
                "internal_date": 1600000000,
                "sender": "other@example.test",
                "subject": "Unrelated message",
                "body": "Different cached content",
                "flags": [],
            }
        )
        (root / ".owned-gui-profile").touch()
        (root / "Heed profile 资料").mkdir()
        env = {
            k: v for k, v in os.environ.items() if not k.upper().startswith(("HEED_", "WEBVIEW2_"))
        }
        report["phase"] = "gui"
        command = [
            "node.exe",
            str(ROOT / "scripts/windows_profile_gui.mjs"),
            str(root),
            str(artifacts),
            scenario,
        ]
        report["command"] = command
        process = subprocess.Popen(
            command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        )
        try:
            stdout, stderr = process.communicate(json.dumps(fixture).encode("utf-8"), timeout=240)
        except subprocess.TimeoutExpired as error:
            partial_stdout = error.output or b""
            partial_stderr = error.stderr or b""
            # The partial streams belong to this synthetic runner, not a real mailbox.
            attempt(
                report,
                "partial_stdout",
                lambda: (artifacts / "node.stdout.log").write_bytes(partial_stdout),
            )
            attempt(
                report,
                "partial_stderr",
                lambda: (artifacts / "node.stderr.log").write_bytes(partial_stderr),
            )
            raise
        report["gui_exit_code"] = process.returncode
        (artifacts / "node.stdout.log").write_bytes(stdout)
        (artifacts / "node.stderr.log").write_bytes(stderr)
        if process.returncode:
            failure(report, "gui_exit", subprocess.CalledProcessError(process.returncode, command))
        report["phase"] = "gui_report"
        gui = json.loads((artifacts / "gui-report.json").read_text(encoding="utf-8"))
        report["gui_result"] = gui
        assert process.returncode == 0 and gui["passed"], "see GUI failure report"
        assert (
            "shell_theme_and_focus" in gui.get("completed", [])
            and gui.get("theme_after_reopen") == "dark"
        ), "current Shell interaction and restored theme are required"
        if scenario == "core-relaunch":
            assert gui["actual_relaunch_validated"] and gui["runner_launches"] == 1, (
                "actual application relaunch required"
            )
        if scenario in ("normal-close", "accessibility", "two-profiles", "event-stages"):
            assert gui["normal_close_validated"] and len(gui["normal_closes"]) == (
                4 if scenario == "two-profiles" else 2
            )
            assert all(
                c["exited"] and c["request"]["requested"] and not c["request"]["forced"]
                for c in gui["normal_closes"]
            )
            assert not gui.get("interruptions"), (
                "forced interruption cannot substitute for normal close"
            )
        if scenario == "accessibility":
            report.update(validate_accessibility(gui))
        report["completed"].append("gui")
        report["phase"] = "state_verification"
        # Independently confirm exit before opening SQLite or removing any files.
        assert cleanup_processes(root)
        report.update(validate_persisted_state(root, gui, scenario))
        if scenario == "event-stages":
            report.update(validate_event_stages(root, artifacts, gui, owners_exited=True))
        report["payload_hashes_after"] = {
            name: package_check.digest(root / name) for name in manifest["files"]
        }
        assert report["payload_hashes_after"] == report["payload_hashes"], (
            "extracted payload changed during the run"
        )
        report["completed"].append("state_verification")
        assert package_check.digest(package) == report["package_sha256"]
        report.update(passed=not report["failures"], phase="complete")
    except Exception as error:
        failure(report, report["phase"], error)
    finally:
        node_exited = True
        if process is not None:
            node_exited = False

            def finish_node():
                if process.poll() is None:
                    # Popen retains the owned native process handle; poll guards PID reuse.
                    subprocess.run(
                        ["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
                        capture_output=True,
                        timeout=30,
                        check=True,
                    )
                return True

            attempt(report, "node_tree_cleanup", finish_node)
            exited = attempt(report, "node_wait", lambda: process.wait(timeout=10))
            node_exited = exited is not None
        processes_exited = (
            attempt(report, "owned_process_cleanup", lambda: cleanup_processes(root))
            if root
            else True
        )
        report["node_exited"] = node_exited
        report["no_owned_processes"] = processes_exited is True
        if root:
            if node_exited and processes_exited:
                attempt(report, "remove_owned_root", lambda: shutil.rmtree(root))
            report["temporary_removed"] = not root.exists()
            if root.exists():
                report["retained_owned_root"] = str(root)
                report["passed"] = False
        report["not_run"] = [
            name
            for name in ["package", "gui", "state_verification"]
            if name not in report["completed"]
        ]
        finish_report(
            artifacts,
            report,
            source_hashes,
            artifacts_ready,
            "Final report directory unavailable; no existing evidence overwritten",
        )
    return 0 if report["passed"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--artifacts", required=True, type=Path)
    parser.add_argument(
        "--expected-sha256",
        required=True,
        help="externally verified package SHA-256; manifest alone is not provenance",
    )
    parser.add_argument(
        "--scenario",
        choices=[
            "interruption",
            "core-relaunch",
            "normal-close",
            "accessibility",
            "two-profiles",
            "event-stages",
        ],
        default="interruption",
    )
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Run with native Windows Python and Node 24+")
    return run(
        args.package.resolve(), args.artifacts.resolve(), args.expected_sha256, args.scenario
    )


if __name__ == "__main__":
    raise SystemExit(main())
