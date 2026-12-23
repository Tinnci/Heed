#!/usr/bin/env python3
"""Check early profile rejection in a trusted Windows package, without opening a mailbox."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import windows_sidecar_startup as sidecar
from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
gui = load_script("gui", ROOT / "scripts/test-windows-profile-gui.py")

CASE_NAMES = [
    "empty",
    "relative",
    "drive_relative",
    "root_relative",
    "slash_relative",
    "invalid_utf16",
    "profile_file",
    "parent_file",
    "webview_file",
    "parent_denied",
    "webview_denied",
]
DENIED_CASES = CASE_NAMES[-2:]


def source_hashes():
    paths = [
        *gui.SOURCES,
        Path(__file__),
        ROOT / "scripts/windows_profile_startup.mjs",
        ROOT / "scripts/test-windows-startup-runner.py",
        ROOT / "scripts/windows-startup-denial.ps1",
        ROOT / "scripts/windows-startup-denial.psm1",
        ROOT / "scripts/test-windows-startup-denial.ps1",
        ROOT / "scripts/windows_sidecar_startup.py",
        ROOT / "scripts/test-windows-sidecar-startup.py",
    ]
    return {p.relative_to(ROOT).as_posix(): gui.package_check.digest(p) for p in paths}


def observe(root):
    result = subprocess.run(
        [
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-File",
            str(ROOT / "scripts/windows-gui-observe.ps1"),
            "-Root",
            str(root),
        ],
        capture_output=True,
        timeout=20,
        check=True,
    )
    processes = json.loads(result.stdout.decode("utf-8-sig"))["processes"]
    assert isinstance(processes, list), "process query must return an array"
    return processes


def snapshot(root):
    # This root is created by the worker; never snapshot a default/user profile.
    return {
        p.relative_to(root).as_posix(): "directory"
        if p.is_dir()
        else hashlib.sha256(p.read_bytes()).hexdigest()
        for p in sorted(root.rglob("*"))
    }


def finish(process):
    if process.poll() is None:
        # Popen holds the native process handle. Do not kill a recycled PID.
        subprocess.run(
            ["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
            capture_output=True,
            timeout=30,
            check=True,
        )
    process.wait(timeout=10)
    return True


def denial_acl(root, artifacts, kind, mode, original_sddl=None):
    command = [
        "powershell.exe",
        "-NoProfile",
        "-NonInteractive",
        "-File",
        str(ROOT / "scripts/windows-startup-denial.ps1"),
        "-Root",
        str(root),
        "-Kind",
        kind,
        "-Mode",
        mode,
    ]
    if original_sddl is not None:
        command += ["-OriginalSddl", original_sddl]
    result = subprocess.run(command, capture_output=True, timeout=20)
    (artifacts / f"{kind}.{mode}.stdout.log").write_bytes(result.stdout)
    (artifacts / f"{kind}.{mode}.stderr.log").write_bytes(result.stderr)
    result.check_returncode()
    report = json.loads(result.stdout.decode("utf-8-sig"))
    assert report["kind"] == kind
    if mode == "acquire":
        assert report["denied"] is True and report["original_sddl"] != report["applied_sddl"]
    else:
        assert report["restored"] is True and report.get("equivalent") is True
        assert report.get("original_sddl") == original_sddl
    return report


def worker(root, artifacts):
    assert (root / ".owned-startup-profile").is_file()
    report = {"passed": False, "cases": [], "failures": [], "phase": "prepare_cases"}
    try:
        cases = root / "startup cases 资料"
        cases.mkdir()
        regular = cases / "regular-file"
        regular.write_bytes(b"owned conflict sentinel")
        conflict = cases / "webview-conflict"
        conflict.mkdir()
        (conflict / "webview").write_bytes(b"owned WebView sentinel")
        for name in DENIED_CASES:
            (cases / name).mkdir()
        before = snapshot(root)
        values = [
            "",
            "relative",
            root.drive + "relative",
            "\\relative",
            "/relative",
            str(cases / "invalid-\ud800"),
            str(regular),
            str(regular / "child"),
            str(conflict),
            str(cases / "parent_denied" / "new-profile"),
            str(cases / "webview_denied"),
        ]
        env = {
            k: v for k, v in os.environ.items() if not k.upper().startswith(("HEED_", "WEBVIEW2_"))
        }
        # Defense in depth: a broken rejection must not read an existing account or vault.
        env.update(
            HEED_IMAP_CONFIG=str(cases / "absent-config.json"),
            HEED_IMAP_PASSWORD="synthetic-unused-password",
        )
        for name, value in zip(CASE_NAMES, values, strict=True):
            report["phase"] = name
            process = None
            acl = None
            item = {"case": name, "profile_value": value}
            report["cases"].append(item)
            try:
                if name in DENIED_CASES:
                    acl = denial_acl(root, artifacts, name, "acquire")
                    item["acl"] = acl
                process = subprocess.Popen(
                    [str(root / "heed-desktop.exe")],
                    cwd=cases,
                    env={**env, "HEED_PROFILE_DIR": value},
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                )
                item["pid"] = process.pid
                try:
                    stdout, stderr = process.communicate(timeout=15)
                except subprocess.TimeoutExpired as error:
                    (artifacts / f"{name}.stdout.log").write_bytes(error.output or b"")
                    (artifacts / f"{name}.stderr.log").write_bytes(error.stderr or b"")
                    raise
                (artifacts / f"{name}.stdout.log").write_bytes(stdout)
                (artifacts / f"{name}.stderr.log").write_bytes(stderr)
                item["exit_code"] = process.returncode
                assert process.returncode == 2, "invalid profile must exit with code 2"
                expected = (
                    b"valid Unicode"
                    if name == "invalid_utf16"
                    else b"nonempty absolute path"
                    if name in CASE_NAMES[:5]
                    else b"could not be prepared"
                )
                assert b"HEED_PROFILE_DIR" in stderr and expected in stderr, (
                    "missing profile diagnostic"
                )
                if name in DENIED_CASES:
                    assert b"os error 5" in stderr, "native access-denied diagnostic required"
                assert snapshot(root) == before, "rejection created or changed owned files"
                item.update(diagnostic_verified=True, owned_files_unchanged=True)
                item["remaining_processes"] = observe(root)
                assert not item["remaining_processes"], "processes survived early rejection"
            finally:
                if process is not None:
                    gui.attempt(report, "desktop_cleanup", lambda: finish(process))
                if acl is not None:
                    item["acl_restoration"] = gui.attempt(
                        report,
                        "acl_restore",
                        lambda: denial_acl(root, artifacts, name, "restore", acl["original_sddl"]),
                    )
            assert not report["failures"], "desktop cleanup failed"
        report.update(passed=True, phase="complete", owned_snapshot_before=before)
    except Exception as error:
        gui.failure(report, report["phase"], error)
    (artifacts / "cases-report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    return 0 if report["passed"] else 1


def validate_results(watcher, cases, scenario="invalid-profile"):
    assert watcher["passed"] is True and watcher["worker_exit_code"] == 0
    assert watcher["completed"] == ["default_directory_watchers", "startup_cases"]
    assert watcher["default_change_notifications"] == 0 and watcher["default_watcher_error"] is None
    assert not watcher.get("failures")
    if scenario == "missing-sidecar":
        sidecar.validate(cases)
        return
    assert scenario == "invalid-profile"
    assert cases["passed"] is True and cases["phase"] == "complete" and not cases["failures"]
    assert [c["case"] for c in cases["cases"]] == CASE_NAMES
    for case in cases["cases"]:
        assert case["exit_code"] == 2 and case["diagnostic_verified"] is True
        assert case["owned_files_unchanged"] is True and case["remaining_processes"] == []
        if case["case"] in DENIED_CASES:
            assert case["acl"]["denied"] is True
            assert case["acl_restoration"]["restored"] is True
            assert case["acl_restoration"].get("equivalent") is True
            assert case["acl_restoration"].get("original_sddl") == case["acl"]["original_sddl"]


def run(package, artifacts, expected_sha256, scenario="invalid-profile"):
    report = {"passed": False, "failures": [], "phase": "prepare", "scenario": scenario}
    root = process = None
    ready = False
    try:
        artifacts.mkdir(parents=True, exist_ok=False)
        ready = True
        assert scenario in ("invalid-profile", "missing-sidecar"), "unknown startup scenario"
        report["source_hashes_before"] = source_hashes()
        report["phase"] = "package_trust"
        report["package_sha256"] = gui.package_check.digest(package)
        assert len(expected_sha256) == 64 and report["package_sha256"] == expected_sha256.lower(), (
            "untrusted package"
        )
        root = Path(tempfile.mkdtemp(prefix="heed-windows-startup-"))
        report["owned_root"] = str(root)
        report["phase"] = "extract"
        manifest = gui.package_check.extract_portable(package, root)
        report["payload_hashes"] = manifest["files"]
        (root / ".owned-startup-profile").touch()
        env = {
            k: v for k, v in os.environ.items() if not k.upper().startswith(("HEED_", "WEBVIEW2_"))
        }
        command = [
            "node.exe",
            str(ROOT / "scripts/windows_profile_startup.mjs"),
            sys.executable,
            str(root),
            str(artifacts),
            scenario,
        ]
        report.update(phase="startup", command=command)
        process = subprocess.Popen(
            command,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            stdout, stderr = process.communicate(timeout=240)
        except subprocess.TimeoutExpired as error:
            (artifacts / "node.stdout.log").write_bytes(error.output or b"")
            (artifacts / "node.stderr.log").write_bytes(error.stderr or b"")
            raise
        (artifacts / "node.stdout.log").write_bytes(stdout)
        (artifacts / "node.stderr.log").write_bytes(stderr)
        report["node_exit_code"] = process.returncode
        assert process.returncode == 0, "startup supervisor failed"
        report["watcher"] = json.loads(
            (artifacts / "watcher-report.json").read_text(encoding="utf-8")
        )
        report["cases"] = json.loads((artifacts / "cases-report.json").read_text(encoding="utf-8"))
        validate_results(report["watcher"], report["cases"], scenario)
        report["payload_hashes_after"] = {
            name: gui.package_check.digest(root / name) for name in manifest["files"]
        }
        assert report["payload_hashes_after"] == report["payload_hashes"]
        assert gui.package_check.digest(package) == report["package_sha256"]
        report.update(passed=True, phase="complete")
    except Exception as error:
        gui.failure(report, report["phase"], error)
    finally:
        exited = (
            gui.attempt(report, "supervisor_cleanup", lambda: finish(process)) if process else True
        )
        report["supervisor_exited"] = exited is True
        if root:
            remaining = gui.attempt(report, "final_process_query", lambda: observe(root))
            report["remaining_processes"] = remaining
            if exited and remaining == []:
                gui.attempt(report, "remove_owned_root", lambda: shutil.rmtree(root))
            report["temporary_removed"] = not root.exists()
            if root.exists():
                report["retained_owned_root"] = str(root)
                gui.failure(
                    report,
                    "cleanup",
                    RuntimeError("owned root retained; exit or cleanup not confirmed"),
                )
        gui.finish_report(
            artifacts,
            report,
            source_hashes,
            ready,
            "Existing evidence directory was not overwritten",
        )
    return 0 if report["passed"] else 1


def main():
    if os.name != "nt":
        raise SystemExit("Run with native Windows Python and Node 24+")
    if sys.argv[1:2] == ["--worker"]:
        if sys.argv[4:5] == ["missing-sidecar"]:
            return sidecar.worker(Path(sys.argv[2]), Path(sys.argv[3]), sys.modules[__name__])
        assert not sys.argv[4:] or sys.argv[4:] == ["invalid-profile"]
        return worker(Path(sys.argv[2]), Path(sys.argv[3]))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--expected-sha256", required=True)
    parser.add_argument(
        "--scenario", choices=["invalid-profile", "missing-sidecar"], default="invalid-profile"
    )
    args = parser.parse_args()
    return run(
        args.package.resolve(), args.artifacts.resolve(), args.expected_sha256, args.scenario
    )


if __name__ == "__main__":
    raise SystemExit(main())
