"""Missing-sidecar startup probe; called only inside an owned, verified package copy."""

import json
import os
import subprocess
import time


def data_snapshot(profile, digest):
    # WebView may create its cache before the fallible sidecar spawn.
    return {
        p.relative_to(profile).as_posix(): "directory" if p.is_dir() else digest(p)
        for p in sorted(profile.rglob("*"))
        if p.relative_to(profile).parts[0] != "webview"
    }


def state(core, entry_id):
    return {
        "message": core.call("get_message", {"id": entry_id}),
        "operation": core.call("get_operation", {"command_id": "missing-sidecar-seen"}),
        "events": core.call("export_interactions"),
        "search": core.call("search", {"query": "restore"}),
    }


def restore_sidecar(core, saved, expected, digest):
    assert not core.exists(), "unexpected replacement sidecar; do not overwrite"
    assert saved.is_file() and digest(saved) == expected, "saved sidecar changed"
    saved.rename(core)
    assert digest(core) == expected and not saved.exists()
    return True


def validate(report):
    assert report["passed"] is True and report["phase"] == "complete" and not report["failures"]
    assert report["scenario"] == "missing-sidecar"
    assert report["exit_code"] == 101 and report["diagnostic_verified"] is True
    assert report["remaining_after_exit"] == [] and report["mail_data_unchanged"] is True
    assert report["sidecar_restored"] is True and report["same_state_after_restore"] is True
    assert report["state_after_restore"] == report["state_before"]
    assert report["state_before"]["operation"]["status"] == "pending"


def worker(root, artifacts, startup):
    assert (root / ".owned-startup-profile").is_file()
    gui = startup.gui
    cli = gui.package_check.cli
    digest = gui.package_check.digest
    report = {"passed": False, "scenario": "missing-sidecar", "phase": "seed", "failures": []}
    core = root / "heed-core.exe"
    saved = root / "owned-sidecar.saved"
    profile = root / "Heed profile 资料"
    database = profile / "heed.db"
    process = session = None
    moved = False
    try:
        profile.mkdir()
        assert core.is_file() and not saved.exists()
        report["core_sha256"] = digest(core)
        cli.run_core_command(
            core,
            "sync-fixture",
            database,
            startup.ROOT / "core/tests/fixtures/package-mailbox.json",
        )
        session = cli.Core(core, database, None)
        entry_id = session.call("list_messages")["items"][0]["id"]
        session.call(
            "set_seen", {"command_id": "missing-sidecar-seen", "entry_id": entry_id, "seen": True}
        )
        session.call("record_interaction", {"entry_id": entry_id, "kind": "opened"})
        report["state_before"] = state(session, entry_id)
        assert report["state_before"]["operation"]["status"] == "pending"
        session.close()
        session = None
        report["mail_snapshot_before"] = data_snapshot(profile, digest)
        report["phase"] = "missing_sidecar"
        core.rename(saved)
        moved = True
        assert not core.exists() and digest(saved) == report["core_sha256"]
        env = {
            k: v for k, v in os.environ.items() if not k.upper().startswith(("HEED_", "WEBVIEW2_"))
        }
        env.update(
            HEED_PROFILE_DIR=str(profile),
            HEED_IMAP_CONFIG=str(profile / "absent-config.json"),
            HEED_IMAP_PASSWORD="synthetic-unused-password",
        )
        process = subprocess.Popen(
            [str(root / "heed-desktop.exe")],
            cwd=root,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        report["desktop_pid"] = process.pid
        try:
            stdout, stderr = process.communicate(timeout=30)
        except subprocess.TimeoutExpired as error:
            (artifacts / "missing-sidecar.stdout.log").write_bytes(error.output or b"")
            (artifacts / "missing-sidecar.stderr.log").write_bytes(error.stderr or b"")
            raise
        (artifacts / "missing-sidecar.stdout.log").write_bytes(stdout)
        (artifacts / "missing-sidecar.stderr.log").write_bytes(stderr)
        report["exit_code"] = process.returncode
        assert process.returncode == 101, "missing sidecar must fail startup"
        assert (
            b"Failed to setup app: error encountered during setup hook:" in stderr
            and b"os error 2" in stderr
        ), "missing sidecar diagnostic"
        report["diagnostic_verified"] = True
        # Let the exited host's WebView tree finish naturally; do not count forced
        # cleanup as successful automatic startup-failure cleanup.
        deadline = time.monotonic() + 10
        report["exit_observations"] = []
        while True:
            remaining = startup.observe(root)
            report["exit_observations"].append(remaining)
            if not remaining or time.monotonic() >= deadline:
                break
            time.sleep(0.1)
        report["remaining_after_exit"] = remaining
        assert remaining == [], "processes survived missing-sidecar startup"
        report["mail_snapshot_after"] = data_snapshot(profile, digest)
        assert report["mail_snapshot_after"] == report["mail_snapshot_before"], (
            "failed startup changed mail data"
        )
        report["mail_data_unchanged"] = True
    except Exception as error:
        gui.failure(report, report["phase"], error)
    finally:
        if session is not None:
            gui.attempt(report, "seed_core_cleanup", session.close)
        exited = (
            gui.attempt(report, "desktop_cleanup", lambda: startup.finish(process))
            if process is not None
            else True
        )
        cleaned = gui.attempt(report, "owned_process_cleanup", lambda: gui.cleanup_processes(root))
        if moved and exited and cleaned:
            report["sidecar_restored"] = gui.attempt(
                report,
                "sidecar_restore",
                lambda: restore_sidecar(core, saved, report["core_sha256"], digest),
            )
    if not report["failures"]:
        try:
            report["phase"] = "restored_core"
            session = cli.Core(core, database, None)
            try:
                report["state_after_restore"] = state(session, entry_id)
                assert report["state_after_restore"] == report["state_before"], (
                    "restored core lost state"
                )
            finally:
                session.close()
            report.update(same_state_after_restore=True, passed=True, phase="complete")
            validate(report)
        except Exception as error:
            gui.failure(report, report["phase"], error)
    (artifacts / "cases-report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    return 0 if report["passed"] else 1
