#!/usr/bin/env python3
"""Validate an extracted Linux deb and run backup recovery with its actual core."""

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="Heed .deb to validate (not installed)")
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    with package.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    with tempfile.TemporaryDirectory(prefix="heed-package-") as temporary:
        root = Path(temporary)
        extracted = root / "package"
        subprocess.run(["dpkg-deb", "--extract", str(package), str(extracted)], check=True)
        core = extracted / "usr/bin/heed-core"
        desktop = extracted / "usr/bin/heed-desktop"
        for binary in (core, desktop):
            if not binary.is_file() or not binary.stat().st_mode & 0o111:
                raise RuntimeError(f"missing executable: {binary.relative_to(extracted)}")
        process = cli.Core(core, root / "probe.db", None)
        try:
            hello = process.call("hello")
            required = {
                "list_messages",
                "get_message",
                "search",
                "set_seen",
                "get_operation",
                "get_entry_operation",
                "get_sync_status",
                "record_interaction",
                "export_interactions",
                "prune_shown_events",
                "backup_database",
            }
            missing = required - set(hello["capabilities"])
            if missing:
                raise RuntimeError(f"packaged core lacks capabilities: {sorted(missing)}")
        finally:
            process.close()
        # The same test covers default CLI commands too: --core must reach every child.
        subprocess.run(
            [sys.executable, str(ROOT / "scripts/test-backup.py"), "--core", str(core)],
            check=True,
            timeout=120,
        )
        print(
            json.dumps(
                {
                    "package": str(package),
                    "sha256": digest,
                    "protocol": hello["protocol_version"],
                    "schema": hello["schema_version"],
                    "packaged_backup_recovery": True,
                    "gui_executed": False,
                }
            )
        )


if __name__ == "__main__":
    main()
