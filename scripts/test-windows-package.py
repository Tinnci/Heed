#!/usr/bin/env python3
"""Extract a trusted Heed NSIS/portable package and test its real core on Windows."""

import argparse
import hashlib
import json
import os
import sqlite3
import subprocess
import tempfile
import zipfile
from contextlib import closing
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
cli = load_script("cli", ROOT / "scripts/heed-cli.py")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def extract_portable(package, root):
    expected = {"heed-core.exe", "heed-desktop.exe", "README.txt", "portable-manifest.json"}
    with zipfile.ZipFile(package) as archive:
        names = archive.namelist()
        assert len(names) == len(expected) and set(names) == expected, (
            "Unexpected portable archive layout"
        )
        # Exact flat names reject duplicate entries and traversal before extraction.
        archive.extractall(root)
    manifest = json.loads((root / "portable-manifest.json").read_text(encoding="utf-8"))
    assert manifest["format_version"] == 1 and manifest["product"] == "Heed"
    assert manifest["target"] == "x86_64-pc-windows-msvc" and manifest["version"]
    assert set(manifest["files"]) == expected - {"portable-manifest.json"}
    for name, expected_hash in manifest["files"].items():
        assert digest(root / name) == expected_hash, f"Portable payload hash mismatch: {name}"
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--extractor", default="7z.exe")
    parser.add_argument(
        "--signtool",
        help="require Authenticode /pa verification of both payload executables and the NSIS installer",
    )
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Run with native Windows Python")
    package = args.package.resolve(strict=True)
    package_hash = digest(package)
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="heed-package-") as temporary:
        root = Path(temporary)
        portable = package.suffix.lower() == ".zip"
        manifest = None
        if portable:
            manifest = extract_portable(package, root)
            (artifacts / "extract.log").write_text(
                "Python zipfile: flat layout and manifest hashes verified\n", encoding="utf-8"
            )
        else:
            with (artifacts / "extract.log").open("w") as log:
                subprocess.run(
                    [args.extractor, "x", str(package), "-y", f"-o{root}"],
                    check=True,
                    stdout=log,
                    stderr=subprocess.STDOUT,
                    timeout=120,
                )
        core, desktop = root / "heed-core.exe", root / "heed-desktop.exe"
        for binary in (core, desktop):
            assert binary.is_file() and binary.stat().st_size > 0, f"Missing binary: {binary.name}"
        payload_hashes = {binary.name: digest(binary) for binary in (core, desktop)}
        signatures = []
        if args.signtool:
            with (artifacts / "signatures.log").open("w") as log:
                for binary in ([package] if not portable else []) + [core, desktop]:
                    subprocess.run(
                        [args.signtool, "verify", "/pa", "/all", str(binary)],
                        stdout=log,
                        stderr=subprocess.STDOUT,
                        check=True,
                        timeout=60,
                    )
                    signatures.append(binary.name)
        database = root / "probe.db"
        cli.run_core_command(
            core, "sync-fixture", database, ROOT / "core/tests/fixtures/package-mailbox.json"
        )
        process = cli.Core(core, database, None)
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
            assert required <= set(hello["capabilities"])
            entry = process.call("list_messages")["items"][0]
            assert (
                "Cached package restore body"
                in process.call("get_message", {"id": entry["id"]})["body"]
            )
            queued = process.call(
                "set_seen", {"command_id": "package-seen", "entry_id": entry["id"], "seen": True}
            )
            process.call("record_interaction", {"entry_id": entry["id"], "kind": "opened"})
            detail = process.call("get_message", {"id": entry["id"]})
            events = process.call("export_interactions")
            backup = Path(process.call("backup_database")["backup"])
        finally:
            process.close()
        # Rust canonical paths on Windows have an extended \\?\ prefix; SQLite's
        # URI parser does not accept that prefix as an authority. This test uses
        # a local drive temp directory, so convert only its URI representation.
        sqlite_path = Path(str(backup).removeprefix("\\\\?\\"))
        with closing(sqlite3.connect(f"{sqlite_path.as_uri()}?mode=ro", uri=True)) as connection:
            assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        restored = cli.Core(core, backup, None)
        try:
            assert restored.call("get_message", {"id": entry["id"]}) == detail
            assert restored.call("get_operation", {"command_id": "package-seen"}) == queued
            assert restored.call("export_interactions") == events
            assert restored.call("search", {"query": "restore"})[0]["id"] == entry["id"]
        finally:
            restored.close()
        assert digest(package) == package_hash, "Package changed during validation"
        assert {binary.name: digest(binary) for binary in (core, desktop)} == payload_hashes
        report = {
            "package_sha256": package_hash,
            "core_sha256": digest(core),
            "desktop_sha256": digest(desktop),
            "protocol": hello["protocol_version"],
            "schema": hello["schema_version"],
            "native_windows_core": True,
            "backup_restore": True,
            "installer_executed": False,
            "gui_tested": False,
            "real_account": False,
            "package_format": "portable_zip" if portable else "nsis",
            "authenticode_verified": signatures,
            "portable_manifest": manifest,
        }
    report["temporary_profile_cleaned"] = not root.exists()
    assert report["temporary_profile_cleaned"]
    (artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
