#!/usr/bin/env python3
"""Opt-in real-profile GUI recovery with network isolation and private event exports.

Uses the already authorized small-account trial profile. No SMTP, mailbox
creation/deletion or bulk flags. Stops after any failure; never blindly retries.
"""

import argparse
import datetime
import fcntl
import hashlib
import importlib.util
import json
import os
import stat
import subprocess
import sys
import time
from pathlib import Path

from real_trial_reading import require
from real_trial_recovery import prepare


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--private-root", type=Path, required=True)
    parser.add_argument("--credential-file", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument(
        "--resume",
        action="store_true",
        help="continue an interrupted offline verification without resubmitting its pending operation",
    )
    args = parser.parse_args()
    repo = Path(__file__).resolve().parent.parent
    root = args.private_root.resolve(strict=True)
    require(
        not root.is_relative_to(repo) and stat.S_IMODE(root.stat().st_mode) == 0o700,
        "recovery_private_root_permissions",
    )
    require(root.stat().st_uid == os.getuid(), "recovery_private_root_owner")
    spec = importlib.util.spec_from_file_location(
        "real_setup", Path(__file__).with_name("real-trial-setup.py")
    )
    setup = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(setup)
    password = setup.secret(args.credential_file)
    package = args.package.resolve(strict=True)
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    with (root / "trial.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.resume:
            record = json.loads((root / "offline-recovery.json").read_text())
            require(
                not record["offline_completed"] and not record["restore_requested"],
                "recovery_resume_not_offline",
            )
        else:
            prepare(root, password)
    del password
    common = [
        sys.executable,
        str(Path(__file__).with_name("real-trial-setup.py")),
        str(package),
        "--private-root",
        str(root),
        "--credential-file",
        str(args.credential_file.resolve()),
        "--resume",
    ]
    for stage, command in [
        (
            "offline",
            ["unshare", "--user", "--map-current-user", "--keep-caps", "--net"]
            + common
            + ["--offline-recovery"],
        ),
        ("online", common + ["--finish-recovery"]),
    ]:
        command += ["--artifacts", str(artifacts / stage)]
        started = datetime.datetime.now(datetime.UTC).isoformat()
        before = time.monotonic()
        with (artifacts / (stage + ".log")).open("xb") as output:
            env = dict(os.environ, HEED_TRIAL_HOST_NET_NS=os.readlink("/proc/self/ns/net"))
            result = subprocess.run(
                command, stdout=output, stderr=subprocess.STDOUT, timeout=480, env=env
            )
        (artifacts / (stage + ".command.json")).write_text(
            json.dumps(
                {
                    "command": command,
                    "started_utc": started,
                    "seconds": time.monotonic() - before,
                    "exit_code": result.returncode,
                    "package_sha256": hashlib.sha256(package.read_bytes()).hexdigest(),
                },
                indent=2,
            )
            + "\n"
        )
        print(stage, "exit", result.returncode, flush=True)
        if result.returncode:
            return result.returncode
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(json.dumps({"failure_type": type(error).__name__, "diagnostics_redacted": True}))
        raise SystemExit(1)
