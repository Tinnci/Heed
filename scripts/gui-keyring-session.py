#!/usr/bin/env python3
"""Run the GUI driver with a disposable Secret Service inside its private D-Bus."""

import os
import subprocess
import sys
from pathlib import Path


def main():
    root = Path(os.environ["XDG_RUNTIME_DIR"])
    daemon = subprocess.Popen(
        [
            "gnome-keyring-daemon",
            "--foreground",
            "--unlock",
            "--components=secrets",
            "--control-directory",
            str(root / "keyring-control"),
        ],
        stdin=subprocess.PIPE,
    )
    try:
        daemon.stdin.write(b"heed-disposable-gui-keyring")
        daemon.stdin.close()
        subprocess.run(
            ["gdbus", "wait", "--session", "--timeout", "15", "org.freedesktop.secrets"],
            check=True,
            timeout=20,
        )
        return subprocess.call(sys.argv[1:])
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()
            daemon.wait()


if __name__ == "__main__":
    raise SystemExit(main())
