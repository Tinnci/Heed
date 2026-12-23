#!/usr/bin/env python3
"""Real CLI backup/restore checks for cached mail, events, and pending operations."""

import argparse
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--core", type=Path, default=cli.DEFAULT_CORE, help="core binary under test"
    )
    cli.DEFAULT_CORE = parser.parse_args().core.resolve()
    with tempfile.TemporaryDirectory(prefix="heed-backup-") as temporary:
        root = Path(temporary)
        source, destination = root / "source.db", root / "backup with spaces.db"
        fixture = root / "fixture.json"
        fixture.write_text(
            json.dumps(
                {
                    "account_id": "backup-test",
                    "mailbox": "INBOX",
                    "uidvalidity": 7,
                    "uidnext": 2,
                    "complete": True,
                    "entries": [
                        {
                            "uid": 1,
                            "internal_date": 1700000000,
                            "sender": "test@example.test",
                            "subject": "Backup probe",
                            "body": "Cached restore body",
                            "flags": [],
                        }
                    ],
                }
            )
        )

        def backup(db=source, output=destination):
            return subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/heed-cli.py"),
                    "--core",
                    str(cli.DEFAULT_CORE),
                    "--db",
                    str(db),
                    "backup",
                    "--output",
                    str(output),
                ],
                capture_output=True,
                text=True,
                timeout=30,
            )

        missing = root / "missing.db"
        assert backup(missing).returncode != 0
        assert not missing.exists() and not destination.exists()
        cli.run_core_command(cli.DEFAULT_CORE, "sync-fixture", source, fixture)
        submission = cli.run_core_command(
            cli.DEFAULT_CORE, "prepare-mail", source, ROOT / "core/tests/fixtures/local-draft.json"
        )[0]
        core = cli.Core(cli.DEFAULT_CORE, source, None)
        try:
            entry = core.call("list_messages")["items"][0]
            queued = core.call(
                "set_seen", {"command_id": "backup-seen", "entry_id": entry["id"], "seen": True}
            )
            core.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
            detail = core.call("get_message", {"id": entry["id"]})
            events = core.call("export_interactions")
            assert "backup_database" in core.call("hello")["capabilities"]
            live_backup = Path(core.call("backup_database")["backup"])
            second_live = Path(core.call("backup_database")["backup"])
            assert live_backup.parent == source.parent / "backups"
            assert live_backup != second_live and second_live.exists()
            assert not list(live_backup.parent.glob("*.part"))
            try:
                core.call("backup_database", {"destination": str(root / "unexpected.db")})
                raise AssertionError("caller-controlled path accepted")
            except cli.CoreError:
                pass
            assert not (root / "unexpected.db").exists()
            assert core.call("get_message", {"id": entry["id"]}) == detail
            # A second process must respect the source profile lock, even for backup.
            assert backup().returncode != 0
            assert not destination.exists()
        finally:
            core.close()
        raw = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/heed-cli.py"),
                "--core",
                str(cli.DEFAULT_CORE),
                "--db",
                str(source),
                "operation",
                "backup-seen",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        explained = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/heed-cli.py"),
                "--core",
                str(cli.DEFAULT_CORE),
                "--db",
                str(source),
                "operation",
                "backup-seen",
                "--explain",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        explanation = json.loads(explained.stdout)
        assert explanation["operation"] == json.loads(raw.stdout) == queued
        contract = json.loads((ROOT / "shared/operation-states.json").read_text())
        js = "import {describeOperation} from './desktop/src/operation-state.ts'; console.log(JSON.stringify(describeOperation('pending', false)));"
        frontend = subprocess.run(
            ["node", "--input-type=module", "-e", js],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        )
        assert explanation["meaning"] == json.loads(frontend.stdout)
        assert explanation["meaning_version"] == contract["version"]
        result = backup()
        assert result.returncode == 0, result.stderr
        assert json.loads(result.stdout)["backup"] == str(destination)
        if os.name == "posix":
            assert destination.stat().st_mode & 0o777 == 0o600
        before = destination.read_bytes()
        assert backup().returncode != 0
        assert destination.read_bytes() == before, "existing destination overwritten"
        empty = root / "existing-empty.db"
        empty.touch()
        assert backup(output=empty).returncode != 0 and empty.read_bytes() == b""
        with sqlite3.connect(f"{destination.as_uri()}?mode=ro", uri=True) as connection:
            assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        for snapshot in [destination, live_backup, second_live]:
            if os.name == "posix":
                assert snapshot.stat().st_mode & 0o777 == 0o600
            with sqlite3.connect(f"{snapshot.as_uri()}?mode=ro", uri=True) as connection:
                assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            restored = cli.Core(cli.DEFAULT_CORE, snapshot, None)
            try:
                assert restored.call("get_message", {"id": entry["id"]}) == detail
                assert restored.call("get_operation", {"command_id": "backup-seen"}) == queued
                assert restored.call("export_interactions") == events
                assert (
                    restored.call("get_submission", {"command_id": "greenmail-example-1"})
                    == submission
                )
                assert restored.call("search", {"query": "restore"})[0]["id"] == entry["id"]
            finally:
                restored.close()
        print(
            json.dumps(
                {
                    "restored_cached_mail": True,
                    "pending_operation": True,
                    "events": True,
                    "search": True,
                    "overwrite_refused": True,
                    "source_lock_respected": True,
                    "frozen_submission": True,
                    "live_rpc_backups": 2,
                }
            )
        )


if __name__ == "__main__":
    main()
