#!/usr/bin/env python3
"""Opt-in native Windows credential test on a unique synthetic target only."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PREFIX = "windows_credentials_test::"


def run_test(binary, name, env, timeout=45):
    process = subprocess.Popen(
        [str(binary), "--ignored", "--exact", PREFIX + name, "--nocapture"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        creationflags=subprocess.CREATE_NEW_PROCESS_GROUP,
    )
    try:
        output, _ = process.communicate(timeout=timeout)
        sys.stdout.buffer.write(output)
        sys.stdout.buffer.flush()
        return process.returncode, output
    except subprocess.TimeoutExpired:
        # Stop only this owned test tree before starting independent cleanup.
        subprocess.run(
            ["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
            check=True,
            capture_output=True,
            timeout=15,
        )
        process.wait(timeout=10)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", required=True, type=Path)
    parser.add_argument(
        "--inject-failure",
        action="store_true",
        help="expect an intentional panic after saving, then verify cleanup",
    )
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Run with native Windows Python and MSVC Rust")
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    # Cargo's JSON stdout identifies the actual test executable. No vault access
    # occurs while compiling, and no shell command contains a password.
    build = subprocess.run(
        ["cargo", "test", "--locked", "-p", "heed-desktop", "--no-run", "--message-format=json"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        check=True,
        timeout=600,
    )
    binaries = []
    for line in build.stdout.splitlines():
        message = json.loads(line)
        if (
            message.get("reason") == "compiler-artifact"
            and message["profile"]["test"]
            and message["target"]["name"] == "heed-desktop"
            and message.get("executable")
        ):
            binaries.append(Path(message["executable"]))
    assert len(binaries) == 1, "expected one native desktop test executable"
    binary = binaries[0]
    listed = subprocess.run(
        [str(binary), "--list"], capture_output=True, check=True, timeout=15
    ).stdout
    for name in ["roundtrip", "child_read", "cleanup"]:
        assert (PREFIX + name + ": test").encode() in listed
    token = uuid.uuid4().hex
    account = "heed-windows-test-" + token
    root = Path(tempfile.gettempdir()).resolve() / ("heed-windows-credentials-" + token)
    root.mkdir()  # Unique, exclusively created; never an existing profile.
    env = {key: value for key, value in os.environ.items() if not key.startswith("HEED_")}
    env.update(
        HEED_WINDOWS_CREDENTIAL_TEST="1",
        HEED_CREDENTIAL_TEST_ACCOUNT=account,
        HEED_CREDENTIAL_TEST_DIR=str(root),
    )
    if args.inject_failure:
        env["HEED_WINDOWS_CREDENTIAL_INJECT_PANIC"] = "1"
    with binary.open("rb") as stream:
        binary_hash = hashlib.file_digest(stream, "sha256").hexdigest()
    report = {
        "account": account,
        "temporary_profile": str(root),
        "test_binary_sha256": binary_hash,
        "injected_failure": args.inject_failure,
        "real_account": False,
        "gui_tested": False,
        "cleanup_verified": False,
    }
    try:
        report["roundtrip_exit"], output = run_test(binary, "roundtrip", env)
        expected = 101 if args.inject_failure else 0
        assert report["roundtrip_exit"] == expected, "unexpected credential test outcome"
        if args.inject_failure:
            assert b"intentional failure after synthetic credential creation" in output
            assert (root / "owned-target").is_file() and (root / "profile/imap.json").is_file()
    finally:
        cleanup_exit, _ = run_test(binary, "cleanup", env)
        report["cleanup_exit"] = cleanup_exit
        report["cleanup_verified"] = cleanup_exit == 0
        if cleanup_exit == 0:
            shutil.rmtree(root)
        report["temporary_profile_cleaned"] = not root.exists()
        # Emit stdout for environments protecting newly created Windows log files.
        print(json.dumps(report), flush=True)
        (artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        assert cleanup_exit == 0, "cleanup failed; retain the reported directory for recovery"


if __name__ == "__main__":
    main()
