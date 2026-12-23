#!/usr/bin/env python3
"""Scoped OS-keyring credential helpers shared by Heed CLI `auth` commands.

Matches `desktop/src-tauri/src/credential_store.rs`:
- Service: `dev.heed.mail.imap`
- Scoped key: `v1:<sha256(realpath(profile_dir))[:24]>:<protocol>:<sha256(account_id)[:24]>`
- Envelope: `{"version": 1, "kind": "password", "secret": "..."}`

Never prints passwords and never falls back to plaintext files when the OS keyring
is unavailable.
"""

from __future__ import annotations

import getpass
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

CREDENTIAL_SERVICE = "dev.heed.mail.imap"


def scoped_key(profile_dir: Path, account_id: str, protocol: str = "imap") -> str:
    canonical = os.path.realpath(profile_dir)
    profile_hash = hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:24]
    account_hash = hashlib.sha256(account_id.encode("utf-8")).hexdigest()[:24]
    return f"v1:{profile_hash}:{protocol}:{account_hash}"


def write_config_atomic(path: Path, config: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    data = (json.dumps(config, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    fd, tmp_name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
    tmp_path = Path(tmp_name)
    try:
        os.chmod(tmp_path, 0o600)
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp_path, path)
    except Exception:
        tmp_path.unlink(missing_ok=True)
        raise


def encode_password_envelope(secret: str) -> str:
    return json.dumps({"version": 1, "kind": "password", "secret": secret})


def decode_password_envelope(raw: str) -> str:
    stripped = raw.strip()
    if stripped.startswith("{"):
        payload = json.loads(stripped)
        if not isinstance(payload, dict) or payload.get("version") != 1:
            raise ValueError("unsupported credential envelope version")
        if payload.get("kind") != "password" or not isinstance(payload.get("secret"), str):
            raise ValueError("credential envelope does not hold a password")
        return payload["secret"]
    return raw


def _secret_tool_path() -> str | None:
    return shutil.which("secret-tool")


def keyring_store_password(profile_dir: Path, account_id: str, password: str) -> str:
    tool = _secret_tool_path()
    if not tool:
        raise RuntimeError("secret-tool is unavailable; refusing to store password in plaintext")
    key = scoped_key(profile_dir, account_id, "imap")
    envelope = encode_password_envelope(password)
    proc = subprocess.run(
        [
            tool,
            "store",
            f"--label=Heed IMAP ({account_id})",
            "service",
            CREDENTIAL_SERVICE,
            "username",
            key,
        ],
        input=envelope,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError("OS keyring rejected storing credential (locked or unavailable)")
    return key


def keyring_lookup_status(profile_dir: Path, account_id: str) -> str:
    """Returns 'configured', 'missing', or 'unavailable' without exposing secret bytes."""
    tool = _secret_tool_path()
    if not tool:
        return "unavailable"
    key = scoped_key(profile_dir, account_id, "imap")
    proc = subprocess.run(
        [tool, "lookup", "service", CREDENTIAL_SERVICE, "username", key],
        stdin=subprocess.DEVNULL,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode == 0 and proc.stdout:
        return "configured"
    stderr_lower = proc.stderr.strip().lower()
    if proc.returncode == 1 and ("not found" in stderr_lower or "no such" in stderr_lower):
        return "missing"
    return "unavailable"


def keyring_read_password(profile_dir: Path, account_id: str) -> str | None:
    tool = _secret_tool_path()
    if not tool:
        return None
    key = scoped_key(profile_dir, account_id, "imap")
    proc = subprocess.run(
        [tool, "lookup", "service", CREDENTIAL_SERVICE, "username", key],
        stdin=subprocess.DEVNULL,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0 or not proc.stdout:
        return None
    return decode_password_envelope(proc.stdout)


def keyring_delete_password(profile_dir: Path, account_id: str) -> bool:
    tool = _secret_tool_path()
    if not tool:
        raise RuntimeError("secret-tool is unavailable")
    key = scoped_key(profile_dir, account_id, "imap")
    proc = subprocess.run(
        [tool, "clear", "service", CREDENTIAL_SERVICE, "username", key],
        stdin=subprocess.DEVNULL,
        text=True,
        capture_output=True,
        check=False,
    )
    return proc.returncode == 0


def read_password_input(from_stdin: bool) -> str:
    if from_stdin:
        value = sys.stdin.readline().rstrip("\r\n")
    else:
        value = getpass.getpass("IMAP password: ")
    if not value:
        raise ValueError("password must not be empty")
    return value


def probe_imap_read_only(core_binary: Path, config_path: Path, password: str) -> dict[str, Any]:
    env = os.environ.copy()
    env.pop("HEED_IMAP_PASSWORD", None)
    env["HEED_READ_ONLY"] = "1"
    proc = subprocess.run(
        [str(core_binary), "probe-imap", str(config_path), "--password-stdin"],
        env=env,
        input=f"{password}\n",
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout).strip() or "IMAP probe failed")
    return json.loads(proc.stdout)
