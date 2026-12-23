#!/usr/bin/env python3
"""Packaged first-run acceptance on a unique synthetic Windows credential target."""

import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from gui_online import PASSWORD, local_mailbox
from script_modules import load_script
from windows_password_state import recovery_fixture, validate_recovery_state
from windows_setup_mailbox import require_greenmail

ROOT = Path(__file__).resolve().parent.parent
gui = load_script("profile_gui", Path(__file__).with_name("test-windows-profile-gui.py"))
SOURCES = [
    *gui.SOURCES,
    Path(__file__),
    ROOT / "scripts/windows_setup_mailbox.py",
    ROOT / "scripts/gui_online.py",
    ROOT / "scripts/windows_password_state.py",
    ROOT / "desktop/src-tauri/src/windows_credentials_test.rs",
]


def source_hashes():
    return {p.relative_to(ROOT).as_posix(): gui.package_check.digest(p) for p in SOURCES}


def validate_online_state(root, report, account, mailbox, port):
    profile = root / "Heed profile 资料"
    config = (profile / "imap.json").read_bytes()
    assert json.loads(config) == {
        "account_id": account,
        "host": "127.0.0.1",
        "port": port,
        "username": "heed",
        "mailbox": mailbox,
        "transport": "local_plaintext",
    }
    assert PASSWORD.encode() not in config

    def owned_path(field, directory):
        path = Path(report[field].removeprefix("\\\\?\\"))
        assert path.parent == profile / directory
        return path

    metadata = owned_path("metadata_backup", "backups")
    final = owned_path("backup", "backups")
    assert metadata != final
    with closing(sqlite3.connect(f"{metadata.as_uri()}?mode=ro", uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert db.execute("SELECT subject,body FROM mailbox_entries WHERE active=1").fetchall() == [
            ("Online GUI probe", None)
        ]
    operations = []
    events = [
        json.loads(line)
        for line in owned_path("export", "exports").read_text(encoding="utf-8").splitlines()
    ]
    assert sum(e["kind"] == "opened" for e in events) == 1
    assert all(
        set(e) == {"format_version", "sequence", "occurred_at", "entry_id", "kind"}
        and e["format_version"] == 1
        for e in events
    )
    assert [e["sequence"] for e in events] == sorted({e["sequence"] for e in events})
    for path in [final, profile / "heed.db"]:
        with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)) as db:
            assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            entries = db.execute(
                "SELECT subject,body FROM mailbox_entries WHERE active=1 ORDER BY subject"
            ).fetchall()
            assert len(entries) == 2 and entries[0] == ("New arrival probe", None)
            assert entries[1][0] == "Online GUI probe" and "Fetched network body" in entries[1][1]
            rows = db.execute(
                "SELECT o.id,o.command_id,o.entry_id,m.account_id,m.server_name,e.uidvalidity,e.uid,o.desired_state,o.status "
                "FROM operation_outbox o JOIN mailbox_entries e ON e.id=o.entry_id JOIN mailboxes m ON m.id=e.mailbox_id ORDER BY o.id"
            ).fetchall()
            assert (
                len(rows) == 1
                and rows[0][3:5] == (account, mailbox)
                and rows[0][-2:] == ("seen", "remote_confirmed")
            )
            operations.append(rows)
            saved = {
                r[0]: r[1:]
                for r in db.execute(
                    "SELECT sequence,occurred_at,entry_id,kind FROM interaction_events"
                )
            }
            assert all(
                saved[e["sequence"]] == (e["occurred_at"], e["entry_id"], e["kind"]) for e in events
            )
    assert operations[0] == operations[1]
    return {
        "metadata_before_body_fetch": True,
        "confirmed_identity_preserved": True,
        "database_and_backups_integrity": True,
        "events_preserved": len(events),
        "config_excludes_password": True,
    }


def validate_gui(report, scenario="initial-setup"):
    assert scenario in ("initial-setup", "password-recovery", "password-correction")
    assert report["passed"] and report["scenario"] == scenario
    assert report["actual_relaunch_validated"]
    if scenario == "initial-setup":
        assert report["initial_setup_validated"] and report["reading_kept_remote_unread"]
    else:
        assert report["password_recovery_validated"] and report["offline_pending_validated"]
        assert (
            report["password_cancel_cleared"]
            and report["empty_password_rejected"]
            and report["config_unchanged"]
        )
    assert report["relaunch_request"]["runner_launches"] == 1 and report["runner_launches"] == 2
    assert [p["expected_online"] for p in report["process_observations"]] == (
        [False, True, True, True] if scenario == "password-correction" else [False, True, True]
    )
    if scenario == "password-correction":
        rejected = report["login_rejection"]
        assert rejected["error_code"] == "imap_login_rejected"
        assert all(
            rejected[k] for k in ["core_available", "cached_search_and_read", "remote_unread"]
        )
        relaunches = report["relaunches"]
        assert len(relaunches) == 2 and all(r["runner_launches"] == 1 for r in relaunches)
        assert relaunches[0]["replacement"] == relaunches[1]["previous"]
        hosts = [relaunches[0]["previous"]["host"], *(r["replacement"]["host"] for r in relaunches)]
        assert len({(h["ProcessId"], h["Created"]) for h in hosts}) == 3
        assert "login_rejected" in report["completed"] and report["rejected_backup"]
    assert report["remote_seen_confirmed"] and report["new_arrival"]
    assert report["normal_close_validated"] and len(report["normal_closes"]) == 2
    assert all(
        c["exited"] and c["request"]["requested"] and not c["request"]["forced"]
        for c in report["normal_closes"]
    )
    assert not report.get("interruptions")


def run(
    package,
    helper,
    artifacts,
    package_sha256,
    helper_sha256,
    port,
    inject_after_setup=False,
    scenario="initial-setup",
    inject_after_password=False,
    inject_after_rejection=False,
):
    report = {
        "passed": False,
        "phase": "prepare",
        "failures": [],
        "real_account": False,
        "injected_after_setup": inject_after_setup,
        "credential_cleanup_verified": False,
        "scenario": scenario,
        "injected_after_password": inject_after_password,
        "injected_after_rejection": inject_after_rejection,
    }
    root = process = mailbox_context = None
    claimed = False
    ready = False
    helper_env = None
    try:
        artifacts.mkdir(parents=True, exist_ok=False)
        ready = True
        assert scenario in ("initial-setup", "password-recovery", "password-correction")
        assert not inject_after_setup or scenario == "initial-setup"
        assert not inject_after_password or scenario == "password-recovery"
        assert not inject_after_rejection or scenario == "password-correction"
        report["source_hashes_before"] = source_hashes()
        report["phase"] = "trust"
        report["package_sha256"] = gui.package_check.digest(package)
        report["helper_sha256"] = gui.package_check.digest(helper)
        assert len(package_sha256) == 64 and report["package_sha256"] == package_sha256.lower(), (
            "externally verified package SHA required"
        )
        assert len(helper_sha256) == 64 and report["helper_sha256"] == helper_sha256.lower(), (
            "externally verified credential helper SHA required"
        )
        report["phase"] = "server"
        require_greenmail(port)
        mailbox_context = local_mailbox(port)
        mailbox = mailbox_context.__enter__()
        report["mailbox"] = mailbox.name
        token = uuid.uuid4().hex
        account = "heed-windows-test-" + token
        root = Path(tempfile.gettempdir()).resolve() / ("heed-windows-credentials-" + token)
        root.mkdir()
        report.update(account=account, owned_root=str(root))
        manifest = gui.package_check.extract_portable(package, root)
        report["payload_hashes"] = manifest["files"]
        (root / ".owned-gui-profile").touch()
        (root / "Heed profile 资料").mkdir()
        env = {
            k: v for k, v in os.environ.items() if not k.upper().startswith(("HEED_", "WEBVIEW2_"))
        }
        helper_env = {
            **env,
            "HEED_WINDOWS_CREDENTIAL_TEST": "1",
            "HEED_CREDENTIAL_TEST_ACCOUNT": account,
            "HEED_CREDENTIAL_TEST_DIR": str(root),
        }

        def credential(action):
            result = subprocess.run(
                [
                    str(helper),
                    "--ignored",
                    "--exact",
                    "windows_credentials_test::" + action,
                    "--nocapture",
                ],
                env={
                    **helper_env,
                    **({"HEED_CREDENTIAL_EXPECTED": PASSWORD} if action == "gui_read" else {}),
                },
                capture_output=True,
                timeout=30,
            )
            (artifacts / (action + ".stdout.log")).write_bytes(result.stdout)
            (artifacts / (action + ".stderr.log")).write_bytes(result.stderr)
            report[action + "_exit"] = result.returncode
            result.check_returncode()
            assert b"1 passed; 0 failed" in result.stdout, (
                "credential helper must execute exactly one test"
            )

        report["phase"] = "credential_claim"
        claimed = True  # Cleanup also runs if preparation writes a marker then fails.
        credential("gui_prepare")
        report["phase"] = "gui"
        command = [
            "node.exe",
            str(ROOT / "scripts/windows_profile_gui.mjs"),
            str(root),
            str(artifacts),
            scenario,
        ]
        report["command"] = command
        fixture = {
            "account_id": account,
            "mailbox": mailbox.name,
            "port": port,
            "password": PASSWORD,
            "inject_after_setup": inject_after_setup,
            "inject_after_password": inject_after_password,
            "inject_after_rejection": inject_after_rejection,
        }
        if scenario in ("password-recovery", "password-correction"):
            fixture.update(recovery_fixture(mailbox, account))
        process = subprocess.Popen(
            command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        )
        try:
            stdout, stderr = process.communicate(json.dumps(fixture).encode(), timeout=300)
        except subprocess.TimeoutExpired as error:
            (artifacts / "node.stdout.log").write_bytes(error.output or b"")
            (artifacts / "node.stderr.log").write_bytes(error.stderr or b"")
            raise
        (artifacts / "node.stdout.log").write_bytes(stdout)
        (artifacts / "node.stderr.log").write_bytes(stderr)
        report["gui_exit_code"] = process.returncode
        report["gui_result"] = json.loads(
            (artifacts / "gui-report.json").read_text(encoding="utf-8")
        )
        assert process.returncode == 0, "see GUI failure report"
        validate_gui(report["gui_result"], scenario)
        report["phase"] = "state"
        assert gui.cleanup_processes(root)
        credential("gui_read")
        validate_state = (
            validate_online_state if scenario == "initial-setup" else validate_recovery_state
        )
        report.update(validate_state(root, report["gui_result"], account, mailbox.name, port))
        report["payload_hashes_after"] = {
            name: gui.package_check.digest(root / name) for name in manifest["files"]
        }
        assert report["payload_hashes_after"] == report["payload_hashes"]
        assert gui.package_check.digest(package) == package_sha256.lower()
        report.update(passed=True, phase="complete")
    except Exception as error:
        gui.failure(report, report["phase"], error)
    finally:
        node_exited = True
        if process is not None:

            def stop_node():
                if process.poll() is None:
                    subprocess.run(
                        ["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
                        capture_output=True,
                        check=True,
                        timeout=30,
                    )
                process.wait(timeout=10)
                return True

            node_exited = gui.attempt(report, "node_cleanup", stop_node) is True
        report["node_exited"] = node_exited
        processes_exited = (
            gui.attempt(report, "process_cleanup", lambda: gui.cleanup_processes(root)) is True
            if root
            else True
        )
        report["no_owned_processes"] = processes_exited
        if claimed and node_exited and processes_exited:
            report["credential_cleanup_verified"] = (
                gui.attempt(report, "credential_cleanup", lambda: (credential("cleanup"), True)[1])
                is True
            )
        elif claimed:
            gui.failure(
                report,
                "credential_cleanup",
                RuntimeError("retained claim: application exit is not confirmed"),
            )
        if mailbox_context and "mailbox" in report:
            report["mailbox_removed"] = (
                gui.attempt(
                    report,
                    "mailbox_cleanup",
                    lambda: (mailbox_context.__exit__(None, None, None), True)[1],
                )
                is True
            )
        if root:
            if (
                node_exited
                and processes_exited
                and (not claimed or report["credential_cleanup_verified"])
            ):
                gui.attempt(report, "remove_root", lambda: shutil.rmtree(root))
            report["temporary_removed"] = not root.exists()
            if root.exists():
                report["retained_owned_root"] = str(root)
                report["passed"] = False
        gui.finish_report(
            artifacts,
            report,
            source_hashes,
            ready,
            "Existing evidence directory was not overwritten",
        )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--credential-helper", required=True, type=Path)
    parser.add_argument("--expected-sha256", required=True)
    parser.add_argument("--helper-sha256", required=True)
    parser.add_argument("--artifacts", required=True, type=Path)
    parser.add_argument("--imap-port", type=int, default=3143)
    parser.add_argument("--inject-after-setup", action="store_true")
    parser.add_argument(
        "--scenario",
        choices=["initial-setup", "password-recovery", "password-correction"],
        default="initial-setup",
    )
    parser.add_argument("--inject-after-password", action="store_true")
    parser.add_argument("--inject-after-rejection", action="store_true")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("native Windows required")
    raise SystemExit(
        run(
            args.package.resolve(),
            args.credential_helper.resolve(),
            args.artifacts.resolve(),
            args.expected_sha256,
            args.helper_sha256,
            args.imap_port,
            args.inject_after_setup,
            args.scenario,
            args.inject_after_password,
            args.inject_after_rejection,
        )
    )
