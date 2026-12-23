#!/usr/bin/env python3
"""Test native Linux credentials in a disposable D-Bus/keyring/profile session."""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def inside():
    root = Path(os.environ["HEED_CREDENTIAL_TEST_DIR"])
    daemon = subprocess.Popen(
        [
            "gnome-keyring-daemon",
            "--foreground",
            "--unlock",
            "--components=secrets",
            "--control-directory",
            str(root / "control"),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        daemon.stdin.write(b"heed-disposable-keyring-password")
        daemon.stdin.close()
        subprocess.run(
            ["gdbus", "wait", "--session", "--timeout", "15", "org.freedesktop.secrets"],
            check=True,
            timeout=20,
        )
        subprocess.run(
            [
                "cargo",
                "test",
                "-p",
                "heed-desktop",
                "--",
                "--ignored",
                "--exact",
                "tests::native_credentials_roundtrip",
            ],
            cwd=ROOT,
            check=True,
            timeout=180,
        )
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()
            daemon.wait()


def main():
    if sys.argv[1:] == ["--inside"]:
        inside()
        return
    for executable in ("dbus-run-session", "gnome-keyring-daemon", "gdbus", "cargo"):
        if not shutil.which(executable):
            raise SystemExit(f"Missing prerequisite: {executable}")
    with tempfile.TemporaryDirectory(prefix="heed-native-credentials-") as temporary:
        root = Path(temporary)
        for directory in ("data", "config", "runtime", "control"):
            (root / directory).mkdir(mode=0o700)
        env = {
            **os.environ,
            "XDG_DATA_HOME": str(root / "data"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_RUNTIME_DIR": str(root / "runtime"),
            "HEED_CREDENTIAL_TEST_DIR": str(root),
            "HEED_ISOLATED_CREDENTIAL_TEST": "1",
        }
        for name in (
            "DBUS_SESSION_BUS_ADDRESS",
            "GNOME_KEYRING_CONTROL",
            "HEED_IMAP_PASSWORD",
            "HEED_IMAP_CONFIG",
        ):
            env.pop(name, None)
        subprocess.run(
            ["dbus-run-session", "--", sys.executable, str(Path(__file__).resolve()), "--inside"],
            env=env,
            check=True,
            timeout=210,
        )
    print(
        "Native credential create/read/missing/recover/replace/cleanup passed in isolated session."
    )


if __name__ == "__main__":
    main()
