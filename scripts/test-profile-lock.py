#!/usr/bin/env python3
"""Probe real core process locks in a new disposable profile (no account/network)."""

import argparse
import json
import os
import shutil
import sqlite3
import struct
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
package_check = load_script("package_check", ROOT / "scripts/test-windows-package.py")
cli = package_check.cli
COMMAND_ID = "profile-lock-seen"
WINDOWS = os.name == "nt"


def save(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")


def source_hashes():
    return {
        name: package_check.digest(ROOT / name)
        for name in [
            "scripts/test-profile-lock.py",
            "scripts/script_modules.py",
            "scripts/test-profile-lock-runner.py",
            "scripts/test-windows-package.py",
            "scripts/heed-cli.py",
            "scripts/windows-gui-observe.ps1",
            "core/tests/fixtures/package-mailbox.json",
        ]
    }


def snapshot(profile):
    return {
        p.relative_to(profile).as_posix(): "directory" if p.is_dir() else package_check.digest(p)
        for p in sorted(profile.rglob("*"))
    }


def state(core, entry_id):
    return {
        "message": core.call("get_message", {"id": entry_id}),
        "operation": core.call("get_operation", {"command_id": COMMAND_ID}),
        "events": core.call("export_interactions"),
        "search": core.call("search", {"query": "restore"}),
    }


def validate_rejection(code, stdout, stderr):
    assert code == 1, "contender must exit 1"
    assert not stdout, "contender returned data despite the held lock"
    assert b"profile database is already in use" in stderr, "missing lock diagnostic"


def validate_state(expected, actual):
    assert actual == expected, "cache, pending identity, events or search changed"


class OwnedCore(cli.Core):
    def __init__(self, binary, database, sessions):
        # Register before hello, so failed constructors remain available for cleanup.
        sessions.append(self)
        super().__init__(binary, database, None)


def stop(core, *, crash=False):
    process = getattr(core, "process", None)
    if process is None:
        return None
    if crash:
        assert process.poll() is None, "owner exited before intentional termination"
        process.kill()  # Popen holds the native Windows process handle.
        process.wait(timeout=5)
        assert process.returncode != 0
        process.stdin.close()
        process.stdout.close()
        process.stderr.close()
    elif not process.stdout.closed:
        core.close()
    assert process.poll() is not None, "owned core exit not confirmed"
    return {"pid": process.pid, "exit_code": process.returncode, "forced": crash}


def execute(command, artifacts, label, *, input=None):
    try:
        result = subprocess.run(command, input=input, capture_output=True, timeout=15)
    except subprocess.TimeoutExpired as error:
        (artifacts / f"{label}.stdout.log").write_bytes(error.output or b"")
        (artifacts / f"{label}.stderr.log").write_bytes(error.stderr or b"")
        raise
    (artifacts / f"{label}.stdout.log").write_bytes(result.stdout)
    (artifacts / f"{label}.stderr.log").write_bytes(result.stderr)
    save(
        artifacts / f"{label}.command.json",
        {"command": [str(x) for x in command], "exit_code": result.returncode},
    )
    return result


def persisted(database):
    database = Path(str(database).removeprefix("\\\\?\\"))
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as connection:
        assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        return {
            "operations": connection.execute(
                "SELECT o.id,o.command_id,o.entry_id,m.account_id,m.server_name,e.uidvalidity,e.uid,o.desired_state,o.status "
                "FROM operation_outbox o JOIN mailbox_entries e ON e.id=o.entry_id "
                "JOIN mailboxes m ON m.id=e.mailbox_id ORDER BY o.id"
            ).fetchall(),
            "messages": connection.execute(
                "SELECT id,subject,body,uidvalidity,uid FROM mailbox_entries ORDER BY id"
            ).fetchall(),
            "events": connection.execute(
                "SELECT sequence,occurred_at,entry_id,kind FROM interaction_events ORDER BY sequence"
            ).fetchall(),
        }


def exercise(binary, root, artifacts, report, sessions, fail_after_owner=False):
    profile = root / "Lock profile 资料"
    profile.mkdir()
    (profile / "nested").mkdir()
    database = profile / "heed.db"
    seeded = execute(
        [
            str(binary),
            "sync-fixture",
            str(database),
            str(ROOT / "core/tests/fixtures/package-mailbox.json"),
        ],
        artifacts,
        "seed",
    )
    seeded.check_returncode()
    owner = OwnedCore(binary, database, sessions)
    report["owner_pid"] = owner.process.pid
    entry_id = owner.call("list_messages")["items"][0]["id"]
    owner.call("set_seen", {"command_id": COMMAND_ID, "entry_id": entry_id, "seen": True})
    owner.call("record_interaction", {"entry_id": entry_id, "kind": "shown"})
    baseline = state(owner, entry_id)
    assert baseline["operation"]["status"] == "pending"
    assert "Cached package restore body" in baseline["message"]["body"]
    report["baseline"] = baseline
    report["completed"].append("owner_ready")
    if fail_after_owner:
        raise RuntimeError("intentional failure after live owner")
    # A different database may be open concurrently: this is not a global lock.
    sibling = OwnedCore(binary, root / "sibling.db", sessions)
    assert sibling.call("list_messages")["items"] == []
    report["sibling_pid"] = sibling.process.pid
    assert owner.process.poll() is None
    report["sibling_close"] = stop(sibling)
    report["completed"].append("independent_database")
    aliases = [("same_path", database), ("dot_parent", profile / "nested" / ".." / "heed.db")]
    if WINDOWS:
        aliases.extend(
            [
                ("case_variant", Path(str(database).swapcase())),
                ("extended_path", Path("\\\\?\\" + str(database))),
            ]
        )
    report["aliases"] = [label for label, _ in aliases]
    report["contenders"] = []
    request = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {}}).encode()
    for label, path in aliases:
        assert os.path.samefile(database, path), "alias must identify the same existing file"
        before = snapshot(profile)
        result = execute(
            [str(binary), "serve", str(path)],
            artifacts,
            label,
            input=struct.pack(">I", len(request)) + request,
        )
        validate_rejection(result.returncode, result.stdout, result.stderr)
        assert snapshot(profile) == before, "rejected contender changed profile files"
        assert owner.process.poll() is None, "original owner exited during contention"
        validate_state(baseline, state(owner, entry_id))
        report["contenders"].append(
            {
                "case": label,
                "same_file": True,
                "exit_code": result.returncode,
                "profile_unchanged": True,
                "owner_responds": True,
            }
        )
    destination = root / "blocked-backup.db"
    before = snapshot(profile)
    result = execute(
        [str(binary), "backup-db", str(database), str(destination)], artifacts, "blocked-backup"
    )
    validate_rejection(result.returncode, result.stdout, result.stderr)
    assert not destination.exists() and snapshot(profile) == before
    validate_state(baseline, state(owner, entry_id))
    report["completed"].append("contenders_rejected")
    report["backup_rejected_without_output"] = True
    report["normal_owner_close"] = stop(owner)
    assert report["normal_owner_close"]["exit_code"] == 0
    # Persistent lock file presence must not be mistaken for an active lock.
    assert database.with_suffix(".db.lock").is_file()
    reopened = OwnedCore(binary, database, sessions)
    validate_state(baseline, state(reopened, entry_id))
    report["completed"].append("normal_reopen")
    reopened.call("record_interaction", {"entry_id": entry_id, "kind": "opened"})
    committed = state(reopened, entry_id)
    backup = Path(reopened.call("backup_database")["backup"])
    wal = profile / "heed.db-wal"
    assert wal.is_file() and wal.stat().st_size > 0, "need committed data with a live WAL"
    report["wal_bytes_before_crash"] = wal.stat().st_size
    report["committed"] = committed
    report["crashed_owner"] = stop(reopened, crash=True)
    recovered = OwnedCore(binary, database, sessions)
    validate_state(committed, state(recovered, entry_id))
    report["recovered_pid"] = recovered.process.pid
    report["recovered_close"] = stop(recovered)
    assert report["recovered_close"]["exit_code"] == 0
    report["completed"].append("crash_reopen")
    # The live backup captures committed state before the crash independently of RPC.
    before_crash = persisted(backup)
    after_crash = persisted(database)
    assert before_crash == after_crash, "full persisted identities changed after crash"
    assert len(after_crash["operations"]) == 1 and after_crash["operations"][0][-2:] == (
        "seen",
        "pending",
    )
    assert [row[-1] for row in after_crash["events"]] == ["shown", "opened"]
    report["persisted"] = after_crash
    report["completed"].append("backup_and_database_integrity")


def run(artifacts, *, package=None, expected_sha256=None, binary=None, fail_after_owner=False):
    # Evidence is exclusive: do not overwrite earlier runs, even on trust failure.
    artifacts.mkdir(parents=True, exist_ok=False)
    report = {
        "passed": False,
        "completed": [],
        "failures": [],
        "native_windows": WINDOWS,
        "gui_tested": False,
        "real_account": False,
        "network_configured": False,
    }
    sessions = []
    root = None
    old_environment = dict(os.environ)
    try:
        # This executable is a dedicated test process. No environment changes escape it.
        for key in list(os.environ):
            if key.upper().startswith(("HEED_", "WEBVIEW2_")):
                del os.environ[key]
        report["source_hashes_before"] = source_hashes()
        if package:
            assert WINDOWS, "portable package requires native Windows"
            report["package_sha256"] = package_check.digest(package)
            assert (
                expected_sha256
                and len(expected_sha256) == 64
                and report["package_sha256"] == expected_sha256.lower()
            ), "untrusted package"
        root = Path(tempfile.mkdtemp(prefix="heed-profile-lock-"))
        report["owned_root"] = str(root)
        (root / ".owned-profile-lock").touch()
        if package:
            manifest = package_check.extract_portable(package, root)
            report["payload_hashes"] = manifest["files"]
            binary = root / "heed-core.exe"
        binary = binary.resolve(strict=True)
        report["core_sha256"] = package_check.digest(binary)
        exercise(binary, root, artifacts, report, sessions, fail_after_owner)
        assert package_check.digest(binary) == report["core_sha256"]
        if package:
            assert package_check.digest(package) == report["package_sha256"]
            report["payload_hashes_after"] = {
                n: package_check.digest(root / n) for n in manifest["files"]
            }
            assert report["payload_hashes_after"] == report["payload_hashes"]
        report["passed"] = True
    except Exception as error:
        report["failures"].append(f"{type(error).__name__}: {error}")
    finally:
        for core in sessions:
            try:
                stop(core)
            except Exception as error:
                report["failures"].append(f"cleanup: {type(error).__name__}: {error}")
        exited = all(
            getattr(core, "process", None) is None or core.process.poll() is not None
            for core in sessions
        )
        report["all_owned_handles_exited"] = exited
        report["core_exits"] = [
            {"pid": core.process.pid, "exit_code": core.process.returncode}
            for core in sessions
            if getattr(core, "process", None) is not None
        ]
        if root:
            try:
                if WINDOWS:
                    observed = execute(
                        [
                            "powershell.exe",
                            "-NoProfile",
                            "-NonInteractive",
                            "-File",
                            str(ROOT / "scripts/windows-gui-observe.ps1"),
                            "-Root",
                            str(root),
                        ],
                        artifacts,
                        "final-processes",
                    )
                    observed.check_returncode()
                    report["remaining_processes"] = json.loads(observed.stdout.decode("utf-8-sig"))[
                        "processes"
                    ]
                    assert report["remaining_processes"] == [], "owned processes remain"
                assert exited, "owned process exit not confirmed"
                shutil.rmtree(root)
            except Exception as error:
                report["failures"].append(f"cleanup: {type(error).__name__}: {error}")
            report["owned_root_removed"] = not root.exists()
        try:
            report["source_hashes_after"] = source_hashes()
            assert report["source_hashes_before"] == report["source_hashes_after"]
        except Exception as error:
            report["failures"].append(f"inputs: {type(error).__name__}: {error}")
        os.environ.clear()
        os.environ.update(old_environment)
        report["passed"] = report["passed"] and not report["failures"]
        save(artifacts / "report.json", report)
    print(
        json.dumps(
            {
                "passed": report["passed"],
                "failures": report["failures"],
                "artifacts": str(artifacts),
            }
        )
    )
    return 0 if report["passed"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--core", type=Path)
    source.add_argument("--package", type=Path)
    parser.add_argument("--expected-sha256")
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument(
        "--fail-after-owner",
        action="store_true",
        help="exercise failure cleanup after acquiring the lock",
    )
    args = parser.parse_args()
    return run(
        args.artifacts.resolve(),
        package=args.package.resolve() if args.package else None,
        expected_sha256=args.expected_sha256,
        binary=args.core,
        fail_after_owner=args.fail_after_owner,
    )


if __name__ == "__main__":
    raise SystemExit(main())
