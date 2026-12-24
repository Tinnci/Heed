#!/usr/bin/env python3
"""Thin stdio MCP Server exposing Heed read-only retrieval, render, and storage tools."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

_VALID_VIEWS = ("metadata", "overview", "text")
_VALID_FORMATS = ("html", "pdf", "png")


def _invalid_arg(message: str) -> dict[str, Any]:
    return {
        "ok": False,
        "error": {
            "code": "INVALID_ARGUMENT",
            "message": message,
            "retryable": False,
        },
    }


def _resolve_heed_cmd() -> list[str]:
    override = os.environ.get("HEED_BIN")
    if override:
        return [override]
    found = shutil.which("heed")
    if found:
        return [found]
    return [sys.executable, str(Path(__file__).with_name("heed-cli.py"))]


def _validate_confined_output_path(
    out: str, env_var: str = "HEED_RENDER_OUT_DIR"
) -> tuple[str | None, dict[str, Any] | None]:
    if not isinstance(out, str) or not out.strip():
        return None, _invalid_arg("out must be a non-empty path")
    base_raw = os.environ.get(env_var, "").strip()
    if not base_raw:
        return None, _invalid_arg(f"{env_var} must be set to allow writing output files")
    base = Path(base_raw).expanduser().resolve()
    target = Path(out).expanduser().resolve()
    if target == base or not target.is_relative_to(base):
        return None, _invalid_arg(f"out must stay strictly inside {env_var}")
    return str(target), None


def _validate_id(name: str, value: str | None) -> dict[str, Any] | None:
    if not isinstance(value, str) or not value or value.startswith("-"):
        return _invalid_arg(f"{name} must be a non-empty string not starting with '-'")
    return None


def _validate_int_range(name: str, value: Any, low: int, high: int) -> dict[str, Any] | None:
    if isinstance(value, bool) or not isinstance(value, int) or value < low or value > high:
        return _invalid_arg(f"{name} must be an integer between {low} and {high}")
    return None


def _parse_json_dict(text: str) -> tuple[bool, Any]:
    if not text:
        return False, None
    try:
        return True, json.loads(text)
    except json.JSONDecodeError:
        return False, None


def _call_heed(
    args: list[str],
    *,
    db_path: str | None = None,
    config_path: str | None = None,
    shared_core: bool = False,
    extra_env: dict[str, str] | None = None,
    timeout: int = 30,
) -> dict[str, Any]:
    cmd = _resolve_heed_cmd()
    if db_path:
        cmd.extend(["--db", db_path])
    if config_path:
        cmd.extend(["--config", config_path])
    if shared_core:
        cmd.append("--shared-core")
    cmd.extend(args)
    env = None
    if extra_env:
        env = os.environ.copy()
        env.update(extra_env)
    try:
        proc = subprocess.run(
            cmd,
            check=False,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            env=env,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return {
            "ok": False,
            "error": {
                "code": "CLI_TIMEOUT",
                "message": f"heed timed out after {timeout}s",
                "retryable": True,
            },
        }
    except OSError as exc:
        return {
            "ok": False,
            "error": {"code": "CLI_EXEC_FAILED", "message": str(exc), "retryable": False},
        }
    stdout = proc.stdout.strip()
    stderr = proc.stderr.strip()
    if proc.returncode == 0:
        ok, payload = _parse_json_dict(stdout)
        if ok and isinstance(payload, dict):
            return payload
        if ok and isinstance(payload, list):
            return {"items": payload}
        if ok:
            return {
                "ok": False,
                "error": {
                    "code": "CLI_ERROR",
                    "message": f"expected JSON object from heed, got {type(payload).__name__}",
                    "retryable": False,
                },
            }
        return {
            "ok": False,
            "error": {
                "code": "INVALID_JSON_OUTPUT",
                "message": stdout or "empty stdout",
                "retryable": False,
            },
        }
    for candidate in (stdout, stderr):
        ok, payload = _parse_json_dict(candidate)
        if ok and isinstance(payload, dict):
            if "ok" in payload:
                return payload
            if isinstance(payload.get("error"), dict):
                return {"ok": False, "error": payload["error"]}
            return {
                "ok": False,
                "error": {
                    "code": "CLI_ERROR",
                    "message": payload.get("message") or json.dumps(payload),
                    "retryable": False,
                },
            }
        if ok:
            return {
                "ok": False,
                "error": {
                    "code": "CLI_ERROR",
                    "message": f"exit code {proc.returncode}: expected JSON object, got {type(payload).__name__}",
                    "retryable": False,
                },
            }
    return {
        "ok": False,
        "error": {
            "code": "INVALID_JSON_OUTPUT",
            "message": stderr or stdout or f"exit code {proc.returncode}",
            "retryable": False,
        },
    }


def build_server(default_db: str | None = None, *, shared_core: bool = False) -> Any:
    try:
        from mcp.server.fastmcp import FastMCP
    except ImportError as exc:
        raise RuntimeError(
            "Heed MCP server requires the `mcp` package (e.g. `uv run --with mcp`)."
        ) from exc

    mcp = FastMCP("heed")

    @mcp.tool()
    def heed_mail_search(
        query: str,
        limit: int = 20,
        sender: str | None = None,
        since: int | None = None,
        before: int | None = None,
        unread: bool | None = None,
        cursor: str | None = None,
        fields: str | None = None,
        compact: bool = False,
        db: str | None = None,
    ) -> dict[str, Any]:
        """Search cached messages locally via Heed (no network)."""
        if err := _validate_int_range("limit", limit, 1, 100):
            return err
        if since is not None and before is not None and since >= before:
            return _invalid_arg("since must be earlier than before")
        args: list[str] = []
        if compact:
            args.append("--compact")
        args.extend(["mail", "search", f"--query={query}", f"--limit={limit}"])
        if sender is not None:
            args.append(f"--sender={sender}")
        if since is not None:
            args.append(f"--since={since}")
        if before is not None:
            args.append(f"--before={before}")
        if unread is True:
            args.append("--unread")
        if cursor is not None:
            args.append(f"--cursor={cursor}")
        if fields is not None:
            args.append(f"--fields={fields}")
        return _call_heed(
            args,
            db_path=db or default_db,
            shared_core=shared_core,
        )

    @mcp.tool()
    def heed_message_get(
        entry_id: str, view: str = "overview", db: str | None = None
    ) -> dict[str, Any]:
        """Read cached message metadata, overview, or text chunk without marking Seen."""
        if err := _validate_id("entry_id", entry_id):
            return err
        if view not in _VALID_VIEWS:
            return _invalid_arg(f"view must be one of: {', '.join(_VALID_VIEWS)}")
        return _call_heed(
            ["message", "get", f"--view={view}", "--", entry_id],
            db_path=db or default_db,
            shared_core=shared_core,
        )

    @mcp.tool()
    def heed_message_content(entry_id: str, db: str | None = None) -> dict[str, Any]:
        """Inspect cached MIME parts, extracted documents, and attachment descriptors."""
        if err := _validate_id("entry_id", entry_id):
            return err
        return _call_heed(
            ["message", "content", "--", entry_id],
            db_path=db or default_db,
            shared_core=shared_core,
        )

    @mcp.tool()
    def heed_render_message(
        output: str,
        entry_id: str | None = None,
        eml: str | None = None,
        fmt: str = "html",
        backend: str = "auto",
        width: int | None = None,
        strict_fidelity: bool = False,
        db: str | None = None,
    ) -> dict[str, Any]:
        """Export raw MIME to HTML/PDF/PNG via Python backend (prefer heed_render_html for pure-Rust HTML)."""
        if bool(entry_id) == bool(eml):
            return _invalid_arg("specify exactly one of entry_id or eml")
        if fmt not in _VALID_FORMATS:
            return _invalid_arg(f"fmt must be one of: {', '.join(_VALID_FORMATS)}")
        if backend not in ("auto", "weasyprint", "linux-browser", "windows-browser"):
            return _invalid_arg(
                "backend must be one of: auto, weasyprint, linux-browser, windows-browser"
            )
        if width is not None and (err := _validate_int_range("width", width, 320, 3840)):
            return err
        if entry_id is not None and (err := _validate_id("entry_id", entry_id)):
            return err
        args = ["render", f"--output={output}", f"--format={fmt}", f"--backend={backend}"]
        if width is not None:
            args.append(f"--width={width}")
        if strict_fidelity:
            args.append("--strict-fidelity")
        if eml:
            args.append(f"--eml={eml}")
        elif entry_id:
            args.extend(["--", entry_id])
        return _call_heed(
            args,
            db_path=(None if eml else (db or default_db)),
            shared_core=False,
            timeout=90,
        )

    @mcp.tool()
    def heed_storage_stats(quota_mb: float | None = None, db: str | None = None) -> dict[str, Any]:
        """Inspect read-only SQLite/WAL/raw-MIME usage, largest entries, and quota status."""
        args = ["storage-stats"]
        if quota_mb is not None:
            args.append(f"--quota-mb={quota_mb}")
        return _call_heed(args, db_path=db or default_db, shared_core=False)

    @mcp.tool()
    def heed_message_batch_get(
        entry_ids: list[str],
        view: str = "overview",
        max_chars: int = 4000,
        fields: str | None = None,
        db: str | None = None,
    ) -> dict[str, Any]:
        """Read 1-100 cached messages in a single core session without marking Seen."""
        if not isinstance(entry_ids, list) or len(entry_ids) < 1 or len(entry_ids) > 100:
            return _invalid_arg("entry_ids must contain between 1 and 100 IDs")
        for item in entry_ids:
            if err := _validate_id("entry_ids item", item):
                return err
        if view not in _VALID_VIEWS:
            return _invalid_arg(f"view must be one of: {', '.join(_VALID_VIEWS)}")
        if err := _validate_int_range("max_chars", max_chars, 1, 32000):
            return err
        args = ["--compact", "message", "batch-get", f"--view={view}", f"--max-chars={max_chars}"]
        if fields is not None:
            args.append(f"--fields={fields}")
        args.extend(["--", *entry_ids])
        return _call_heed(args, db_path=db or default_db, shared_core=shared_core)

    @mcp.tool()
    def heed_message_evidence(
        entry_id: str,
        include_body: bool = False,
        max_passages: int = 8,
        max_chars: int = 4000,
        db: str | None = None,
    ) -> dict[str, Any]:
        """Retrieve bounded, provenance-backed evidence passages for a cached message."""
        if err := _validate_id("entry_id", entry_id):
            return err
        if err := _validate_int_range("max_passages", max_passages, 1, 100):
            return err
        if err := _validate_int_range("max_chars", max_chars, 1, 32000):
            return err
        args = [
            "evidence",
            "get",
            f"--max-passages={max_passages}",
            f"--max-chars={max_chars}",
        ]
        if include_body:
            args.append("--include-body")
        args.extend(["--", entry_id])
        return _call_heed(args, db_path=db or default_db, shared_core=shared_core)

    @mcp.tool()
    def heed_conversation_list(
        account_id: str,
        mailbox: str | None = None,
        limit: int = 20,
        cursor: str | None = None,
        db: str | None = None,
    ) -> dict[str, Any]:
        """List threaded conversations for an account without mutating mailbox state."""
        if err := _validate_id("account_id", account_id):
            return err
        if err := _validate_int_range("limit", limit, 1, 100):
            return err
        args = ["conversation", "list", f"--limit={limit}"]
        if mailbox:
            args.append(f"--mailbox={mailbox}")
        if cursor:
            args.append(f"--cursor={cursor}")
        args.extend(["--", account_id])
        return _call_heed(args, db_path=db or default_db, shared_core=shared_core)

    @mcp.tool()
    def heed_conversation_get(
        entry_id: str,
        account_id: str | None = None,
        mailbox: str | None = None,
        limit: int = 50,
        cursor: str | None = None,
        db: str | None = None,
    ) -> dict[str, Any]:
        """Inspect a conversation thread containing entry_id."""
        if err := _validate_id("entry_id", entry_id):
            return err
        if err := _validate_int_range("limit", limit, 1, 100):
            return err
        args = ["conversation", "get", f"--limit={limit}"]
        if account_id:
            args.append(f"--account-id={account_id}")
        if mailbox:
            args.append(f"--mailbox={mailbox}")
        if cursor:
            args.append(f"--cursor={cursor}")
        args.extend(["--", entry_id])
        return _call_heed(args, db_path=db or default_db, shared_core=shared_core)

    @mcp.tool()
    def heed_attachment_get(
        entry_id: str,
        attachment_id: str,
        offset: int = 0,
        max_bytes: int = 65536,
        db: str | None = None,
    ) -> dict[str, Any]:
        """Read bounded bytes/metadata of a cached attachment without marking Seen."""
        if err := _validate_id("entry_id", entry_id):
            return err
        if err := _validate_id("attachment_id", attachment_id):
            return err
        if isinstance(offset, bool) or not isinstance(offset, int) or offset < 0:
            return _invalid_arg("offset must be a non-negative integer")
        if err := _validate_int_range("max_bytes", max_bytes, 1, 1048576):
            return err
        return _call_heed(
            [
                "attachment",
                "get",
                f"--offset={offset}",
                f"--max-bytes={max_bytes}",
                "--",
                entry_id,
                attachment_id,
            ],
            db_path=db or default_db,
            shared_core=shared_core,
        )

    @mcp.tool()
    def heed_mailboxes(db: str | None = None) -> dict[str, Any]:
        """List locally synced mailboxes with active message/unread counts and sync status."""
        return _call_heed(
            ["mailboxes"],
            db_path=db or default_db,
            shared_core=shared_core,
            extra_env={"HEED_READ_ONLY": "1"},
        )

    @mcp.tool()
    def heed_render_html(
        entry_id: str, out: str | None = None, db: str | None = None
    ) -> dict[str, Any]:
        """Render cached raw MIME to sanitized HTML via the pure-Rust core sanitizer (read-only)."""
        if err := _validate_id("entry_id", entry_id):
            return err
        args = ["render-html"]
        if out is not None:
            resolved_out, err = _validate_confined_output_path(out)
            if err is not None:
                return err
            args.append(f"--out={resolved_out}")
        args.extend(["--", entry_id])
        return _call_heed(
            args,
            db_path=db or default_db,
            shared_core=shared_core,
            extra_env={"HEED_READ_ONLY": "1"},
        )

    @mcp.tool()
    def heed_runtime_status(db: str | None = None) -> dict[str, Any]:
        """Inspect read-only runtime status, storage layout, jobs, and timing metrics."""
        return _call_heed(
            ["rpc", "get_runtime_status"],
            db_path=db or default_db,
            shared_core=shared_core,
            extra_env={"HEED_READ_ONLY": "1"},
        )

    @mcp.tool()
    def heed_backfill_bodies(
        config: str,
        db: str | None = None,
        limit: int = 20,
        max_bytes: int = 20 * 1024 * 1024,
        max_message_bytes: int = 524288,
        timeout: int = 60,
    ) -> dict[str, Any]:
        """Fetch missing message bodies newest-first over one read-only IMAP session."""
        if err := _validate_int_range("limit", limit, 1, 200):
            return err
        if isinstance(max_bytes, bool) or max_bytes <= 0:
            return _invalid_arg("max_bytes must be > 0")
        if isinstance(max_message_bytes, bool) or max_message_bytes <= 0:
            return _invalid_arg("max_message_bytes must be > 0")
        if err := _validate_int_range("timeout", timeout, 1, 120):
            return err
        return _call_heed(
            [
                "backfill-bodies",
                f"--limit={limit}",
                f"--max-bytes={max_bytes}",
                f"--max-message-bytes={max_message_bytes}",
            ],
            db_path=db or default_db,
            config_path=config,
            shared_core=shared_core,
            extra_env={"HEED_READ_ONLY": "1"},
            timeout=timeout,
        )

    @mcp.tool()
    def heed_sync_once(
        config: str,
        db: str | None = None,
        read_only: bool = True,
        timeout: int = 60,
    ) -> dict[str, Any]:
        """Run one bounded incremental IMAP sync with an explicit config and timeout (1-120s)."""
        if err := _validate_int_range("timeout", timeout, 1, 120):
            return err
        if not read_only and os.environ.get("HEED_MCP_ALLOW_WRITE") != "1":
            return {
                "ok": False,
                "error": {
                    "code": "READ_ONLY_MODE",
                    "message": "read_only=False is blocked unless HEED_MCP_ALLOW_WRITE=1 is set on the MCP server",
                },
            }
        extra_env = {"HEED_READ_ONLY": "1"} if read_only else None
        return _call_heed(
            ["sync"],
            db_path=db or default_db,
            config_path=config,
            shared_core=False,
            extra_env=extra_env,
            timeout=timeout,
        )

    return mcp


def main() -> int:
    default_db = os.environ.get("HEED_DB") or None
    shared = os.environ.get("HEED_SHARED_CORE") == "1"
    build_server(default_db=default_db, shared_core=shared).run(transport="stdio")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
