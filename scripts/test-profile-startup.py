#!/usr/bin/env python3
"""Reject bad profiles using a real Linux package, before a GUI or core starts."""

import argparse
import hashlib
import json
import os
import subprocess
import tempfile
from pathlib import Path

from profile_gui_checks import snapshot


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    reports = []
    with tempfile.TemporaryDirectory(prefix="heed-profile-failures-") as temporary:
        root = Path(temporary)
        subprocess.run(
            ["dpkg-deb", "-x", str(args.package.resolve()), str(root / "package")], check=True
        )
        app = root / "package/usr/bin/heed-desktop"
        default = root / "data/dev.heed.mail"
        default.mkdir(parents=True)
        (default / "sentinel").write_text("owned synthetic default")
        before = snapshot(default)
        regular = root / "regular-file"
        regular.write_text("do not change")
        blocked = root / "blocked"
        blocked.mkdir(mode=0o500)
        conflict = root / "conflict"
        conflict.mkdir()
        (conflict / "webview").write_text("do not change")
        cases = [
            ("empty", ""),
            ("relative", "relative"),
            ("non_unicode", os.fsdecode(b"/tmp/heed-\xff")),
            ("profile_file", str(regular)),
            ("parent_file", str(regular / "child")),
            ("parent_unwritable", str(blocked / "child")),
            ("webview_file", str(conflict)),
        ]
        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith("HEED_")
            and k not in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS")
        }
        env.update(
            XDG_DATA_HOME=str(root / "data"),
            XDG_CONFIG_HOME=str(root / "config"),
            XDG_CACHE_HOME=str(root / "cache"),
        )
        try:
            for name, value in cases:
                result = subprocess.run(
                    [str(app)],
                    cwd=root,
                    env={**env, "HEED_PROFILE_DIR": value},
                    capture_output=True,
                    timeout=15,
                    umask=0o022,
                )
                (args.artifacts / f"{name}.stderr.log").write_bytes(result.stderr)
                assert result.returncode == 2, (name, result.returncode)
                assert b"HEED_PROFILE_DIR" in result.stderr
                assert snapshot(default) == before
                reports.append(
                    {"case": name, "exit_code": result.returncode, "default_unchanged": True}
                )
            assert regular.read_text() == "do not change"
            assert (conflict / "webview").read_text() == "do not change"
            for p in Path("/proc").iterdir():
                if not p.name.isdigit():
                    continue
                try:
                    target = str((p / "exe").resolve(strict=True))
                except OSError, RuntimeError:
                    continue
                assert not target.startswith(str(root / "package")), (
                    "owned executable survived failure"
                )
        finally:
            blocked.chmod(0o700)
    report = {
        "package_sha256": hashlib.sha256(args.package.read_bytes()).hexdigest(),
        "cases": reports,
        "owned_resources_removed": not root.exists(),
        "no_owned_processes": True,
    }
    (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
