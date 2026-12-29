#!/usr/bin/env python3
"""Scriptable command-line client for the headless Heed core.

The CLI owns one short-lived core process per invocation and exercises the same
versioned RPC boundary as the UI (except `render` and `storage-stats`, which use
read-only SQLite helpers in `heed_render.py`).
"""

import argparse
import base64
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import threading
import uuid
from pathlib import Path

from heed_agent import PROVENANCE_KEYS, AgentError, AgentParser, add_commands
from heed_agent import run as run_agent
from heed_auth import (
    keyring_delete_password,
    keyring_lookup_status,
    keyring_read_password,
    keyring_store_password,
    probe_imap_read_only,
    read_password_input,
    scoped_key,
    write_config_atomic,
)
from heed_render import (
    export_rendered_output,
    inspect_storage_stats,
    read_raw_mime_from_db,
    render_mime_document,
)

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CORE = ROOT / "target" / "debug" / "heed-core"
PROTOCOL = json.loads((ROOT / "shared/core-protocol.json").read_text())
MAX_FRAME = PROTOCOL["max_frame_bytes"]
ONLINE_METHODS = {m["name"] for m in PROTOCOL["methods"] if m.get("requires_online")}


class CoreError(AgentError):
    def __init__(
        self,
        message,
        code="CORE_ERROR",
        suggested_action="Check the profile and core version.",
        retryable=False,
    ):
        super().__init__(code, message, suggested_action, retryable)


def decode_reply(response, expected_id):
    """Match the desktop's envelope/recovery-field checks without coercion."""
    if not isinstance(response, dict) or response.get("jsonrpc") != "2.0":
        raise ValueError("invalid core reply envelope")
    if type(response.get("id")) is not int or response["id"] != expected_id:
        raise ValueError("core response ID mismatch")
    if ("result" in response) == ("error" in response):
        raise ValueError("core reply must contain exactly one result or error")
    if "result" in response:
        return response["result"]
    error = response["error"]
    if (
        not isinstance(error, dict)
        or type(error.get("code")) is not int
        or not -(2**63) <= error["code"] < 2**63
        or not isinstance(error.get("message"), str)
    ):
        raise ValueError("core reply error is malformed")
    code, retryable, action = "CORE_ERROR", False, "Inspect the local operation before retrying."
    if "data" in error:
        data = error["data"]
        if (
            not isinstance(data, dict)
            or not isinstance(data.get("code"), str)
            or not data["code"]
            or type(data.get("retryable")) is not bool
            or not isinstance(data.get("suggested_action"), str)
        ):
            raise ValueError("core error data is malformed")
        code, retryable, action = data["code"], data["retryable"], data["suggested_action"]
    raise CoreError(error["message"], code, action, retryable)


def response_timeout(method):
    # Worker cold start is allowed 45s plus inference; index batches can run 80s.
    if method in ("run_analysis_jobs", "configure_analysis_model"):
        return 150  # Includes verified asset hashing and the 120-second worker ceiling.
    return 90 if method in ("backup_database", "run_index_jobs", "search_content") else 30


STDERR_TAIL_BYTES = 1024
STDERR_SNIPPET_CHARS = 512
_URL_USERINFO_RE = re.compile(r"([a-zA-Z][a-zA-Z0-9+.-]*://)[^\s/@]+@")
_AUTH_HEADER_RE = re.compile(r"(?i)(authorization\s*[:=]\s*(?:bearer|basic)\s+)[^\s,;]+")
_SECRET_KV_RE = re.compile(
    r'(?i)\b(password|passwd|token|secret|authorization)(\s*[:=]\s*)(?:"[^"]*"|\'[^\']*\'|[^\s,;]+)'
)


def redact_stderr_tail(raw: str, max_chars: int = STDERR_SNIPPET_CHARS) -> str:
    """Redact credential-like tokens and collapse stderr into a bounded diagnostic snippet."""
    cleaned = _URL_USERINFO_RE.sub(r"\1***@", raw)
    cleaned = _AUTH_HEADER_RE.sub(r"\1[REDACTED]", cleaned)
    cleaned = _SECRET_KV_RE.sub(r"\1\2[REDACTED]", cleaned)
    collapsed = " ".join(cleaned.split())
    if len(collapsed) > max_chars:
        return collapsed[-max_chars:]
    return collapsed


class Core:
    def __init__(self, binary: Path, database: Path, config: Path | None, shared=False):
        command = [str(binary), "serve-shared" if shared else "serve", str(database)]
        if config:
            command.append(str(config))
        self.process = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env_with_keyring_password(config),
        )
        self._stderr_tail = bytearray()
        self._stderr_lock = threading.Lock()
        self._stderr_thread = threading.Thread(target=self._drain_stderr, daemon=True)
        self._stderr_thread.start()
        self.sequence = 0
        self.failed = False
        try:
            hello = self.call("hello")
            if (
                not isinstance(hello, dict)
                or type(hello.get("protocol_version")) is not int
                or hello["protocol_version"] != PROTOCOL["protocol_version"]
                or type(hello.get("schema_version")) is not int
                or hello["schema_version"] not in PROTOCOL["supported_schema_versions"]
            ):
                raise CoreError("unsupported core protocol/schema")
        except Exception:
            try:
                self.close(report_startup_failure=True)
            except CoreError as error:
                if "profile database is already in use" in str(error):
                    raise CoreError(
                        "profile database is already in use",
                        "PROFILE_IN_USE",
                        "Close the desktop client or other core process for this profile.",
                    ) from error
                if "OWNER_CONFIGURATION_MISMATCH" in str(error):
                    raise CoreError(
                        "shared owner has a different IMAP configuration",
                        "OWNER_CONFIGURATION_MISMATCH",
                        "Close clients and let the owner stop before changing its configuration.",
                    ) from error
                if "CORE_BUSY" in str(error):
                    raise CoreError(
                        "shared owner has reached its client limit",
                        "CORE_BUSY",
                        "Retry after another client disconnects.",
                        retryable=True,
                    ) from error
                raise
            raise

    def call(self, method: str, params: dict | None = None):
        if self.failed:
            raise CoreError("core connection is invalidated", "CORE_TRANSPORT_FAILED")
        if params is not None and not isinstance(params, dict):
            raise CoreError("RPC params must be a JSON object", "INVALID_ARGUMENT")
        self.sequence += 1
        try:
            request = json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": self.sequence,
                    "method": method,
                    "params": params if params is not None else {},
                },
                allow_nan=False,
            ).encode()
        except (ValueError, TypeError) as error:
            raise CoreError("RPC params must contain JSON values", "INVALID_ARGUMENT") from error
        if len(request) > MAX_FRAME:
            raise CoreError("request exceeds core frame limit", "INVALID_ARGUMENT")
        timer = threading.Timer(response_timeout(method), self.invalidate)
        timer.start()
        try:
            self.process.stdin.write(struct.pack(">I", len(request)) + request)
            self.process.stdin.flush()
            header = self._read_exact(4)
            size = struct.unpack(">I", header)[0]
            if size == 0 or size > MAX_FRAME:
                raise ValueError("invalid response frame length")

            def reject_constant(_):
                raise ValueError("non-finite JSON value")

            response = json.loads(self._read_exact(size), parse_constant=reject_constant)
            return decode_reply(response, self.sequence)
        except (OSError, ValueError) as error:
            self.invalidate()
            snippet = self._stderr_snippet(wait_seconds=0.2)
            message = (
                f"core RPC transport or reply is invalid: {snippet}"
                if snippet
                else "core RPC transport or reply is invalid"
            )
            raise CoreError(
                message,
                "CORE_TRANSPORT_FAILED",
                "Reconnect to the core and inspect operation status before retrying writes.",
            ) from error
        finally:
            timer.cancel()

    def _drain_stderr(self):
        stream = self.process.stderr
        if stream is None:
            return
        try:
            while True:
                chunk = stream.read(256)
                if not chunk:
                    break
                with self._stderr_lock:
                    self._stderr_tail.extend(chunk)
                    if len(self._stderr_tail) > STDERR_TAIL_BYTES:
                        del self._stderr_tail[:-STDERR_TAIL_BYTES]
        except OSError:
            pass
        except ValueError:
            pass
        finally:
            try:
                stream.close()
            except OSError:
                pass

    def _stderr_raw(self, wait_seconds: float = 0.0) -> str:
        thread = getattr(self, "_stderr_thread", None)
        if thread is None:
            stream = getattr(self.process, "stderr", None)
            if stream is None:
                return ""
            try:
                data = stream.read()
            except OSError:
                return ""
            except ValueError:
                return ""
            return data.decode(errors="replace") if isinstance(data, bytes) else str(data)
        if wait_seconds > 0 and thread.is_alive():
            thread.join(timeout=wait_seconds)
        with self._stderr_lock:
            return self._stderr_tail.decode(errors="replace")

    def _stderr_snippet(self, wait_seconds: float = 0.0) -> str:
        return redact_stderr_tail(self._stderr_raw(wait_seconds=wait_seconds))

    def invalidate(self):
        self.failed = True
        if self.process.poll() is None:
            self.process.kill()

    def _read_exact(self, size: int) -> bytes:
        data = self.process.stdout.read(size)
        if len(data) != size:
            raise ValueError("core closed the RPC stream early")
        return data

    def close(self, report_startup_failure=False):
        if not self.process.stdin.closed:
            try:
                self.process.stdin.close()
            except OSError:
                if not self.failed:
                    raise
        if self.process.poll() is None:
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.process.stdout.close()
        raw_error = self._stderr_raw(wait_seconds=1.0)
        if self.process.returncode != 0 and (
            not self.failed or (report_startup_failure and raw_error.strip())
        ):
            raise CoreError(
                redact_stderr_tail(raw_error) or f"core exited {self.process.returncode}"
            )


def parse_fields(raw: str | None) -> set[str] | None:
    if raw is None:
        return None
    fields = [item.strip() for item in raw.split(",") if item.strip()]
    if not fields:
        raise CoreError(
            "fields must be a non-empty comma-separated list",
            "INVALID_ARGUMENT",
            "Pass e.g. --fields id,subject,sender.",
        )
    return set(fields)


def project_value(value, field_set: set[str]):
    keep = field_set | PROVENANCE_KEYS
    if isinstance(value, list):
        return [
            {k: v for k, v in item.items() if k in keep} if isinstance(item, dict) else item
            for item in value
        ]
    if isinstance(value, dict):
        if "items" in value and isinstance(value["items"], list):
            return {
                **value,
                "items": project_value(value["items"], field_set),
            }
        if "message" in value and isinstance(value["message"], dict):
            return {
                **value,
                "message": {k: v for k, v in value["message"].items() if k in keep},
            }
        return {k: v for k, v in value.items() if k in field_set}
    return value


def emit(value, pretty: bool, *, compact: bool = False, fields: str | None = None):
    if compact and pretty:
        raise CoreError(
            "--compact and --pretty cannot be combined",
            "INVALID_ARGUMENT",
            "Pass either --compact or --pretty, not both.",
        )
    field_set = parse_fields(fields)
    if field_set is not None:
        value = project_value(value, field_set)
    if compact:
        print(json.dumps(value, ensure_ascii=False, separators=(",", ":")))
    else:
        print(json.dumps(value, ensure_ascii=False, indent=2 if pretty else None))


def load_config(path: Path | None) -> dict:
    if path is None:
        raise CoreError("this command requires --config")
    try:
        data = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as error:
        raise CoreError(
            f"invalid IMAP config file: {error}",
            "INVALID_CONFIG",
            "Verify --config points to a readable JSON IMAP config.",
        ) from error
    if not isinstance(data, dict):
        raise CoreError(
            "IMAP config must be a JSON object",
            "INVALID_CONFIG",
            "Verify --config contains a valid JSON object.",
        )
    return data


def env_with_keyring_password(config_path: Path | None) -> dict[str, str]:
    env = os.environ.copy()
    if config_path is not None and not env.get("HEED_IMAP_PASSWORD"):
        cfg = load_config(config_path)
        secret = keyring_read_password(config_path.parent, cfg.get("account_id", ""))
        if secret is not None:
            env["HEED_IMAP_PASSWORD"] = secret
    return env


def resolve_imap_password(config_path: Path | None) -> str | None:
    if config_path is None:
        return None
    env_secret = os.environ.get("HEED_IMAP_PASSWORD")
    if env_secret:
        return env_secret
    cfg = load_config(config_path)
    return keyring_read_password(config_path.parent, cfg.get("account_id", ""))


def core_config_for_command(args) -> Path | None:
    if args.config is None:
        return None
    if args.shared_core and (
        args.command in ("seen", "unseen", "sync", "backfill-bodies")
        or (args.command == "read" and getattr(args, "fetch", False))
    ):
        return args.config
    if args.command == "rpc" and args.method in ONLINE_METHODS:
        return args.config
    return None


def exit_code_for_error(code: str) -> int:
    if code in ("INVALID_ARGUMENT", "INVALID_CONFIG"):
        return 2
    if code == "NOT_FOUND":
        return 3
    if code in ("READ_ONLY_MODE", "ONLINE_REQUIRED"):
        return 4
    if code in ("PROFILE_IN_USE", "CORE_BUSY"):
        return 5
    if code in ("REMOTE_TIMEOUT", "LOCAL_TASK_TIMEOUT", "imap_deadline_exceeded"):
        return 6
    return 1


def run_core_command(binary: Path, command: str, *args: object, config_path: Path | None = None):
    env = os.environ.copy()
    cmd = [str(binary), command, *(str(arg) for arg in args)]
    stdin_data: str | None = None
    if config_path is not None:
        secret = resolve_imap_password(config_path)
        env.pop("HEED_IMAP_PASSWORD", None)
        if secret is not None:
            cmd.append("--password-stdin")
            stdin_data = f"{secret}\n"
    result = subprocess.run(
        cmd,
        env=env,
        input=stdin_data,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    if result.returncode:
        raise CoreError(result.stderr.strip() or f"{command} exited {result.returncode}")
    return [json.loads(line) for line in result.stdout.splitlines() if line.strip()]


def discover_profiles() -> list[dict]:
    """Return configured and auto-discovered local Heed profiles."""
    found: dict[str, dict] = {}
    profiles_file = Path.home() / ".config" / "heed" / "profiles.json"
    if profiles_file.is_file():
        try:
            raw = json.loads(profiles_file.read_text(encoding="utf-8"))
            if isinstance(raw, dict):
                for name, entry in raw.items():
                    if isinstance(name, str) and isinstance(entry, dict) and entry.get("db"):
                        found[name] = {
                            "name": name,
                            "db": str(entry["db"]),
                            "config": str(entry["config"]) if entry.get("config") else None,
                            "source": "profiles.json",
                        }
        except OSError:
            pass
        except json.JSONDecodeError:
            pass
    cache_dir = Path(__file__).resolve().parent.parent / ".cache"
    if cache_dir.is_dir():
        for db_path in sorted(cache_dir.glob("*.db")):
            stem = db_path.stem
            if stem == "heed" and db_path.stat().st_size < 500_000:
                continue
            prefix = stem.removesuffix("-ro")
            cfg_candidate = cache_dir / f"{prefix}-imap.json"
            if not cfg_candidate.is_file() and prefix == "bulk-mail":
                cfg_candidate = cache_dir / "bulk-imap.json"
            name = prefix
            if name not in found:
                found[name] = {
                    "name": name,
                    "db": str(db_path),
                    "config": str(cfg_candidate) if cfg_candidate.is_file() else None,
                    "source": "cache",
                }
    return list(found.values())


def resolve_named_profile(name: str) -> tuple[Path, Path | None]:
    for item in discover_profiles():
        if item["name"] == name:
            return Path(item["db"]), (Path(item["config"]) if item["config"] else None)
    available = ", ".join(item["name"] for item in discover_profiles()) or "none"
    raise CoreError(
        f"unknown profile: {name}",
        "PROFILE_NOT_FOUND",
        f"Available profiles: {available}. Run `heed profiles` to inspect paths.",
    )


def default_profile_paths() -> tuple[Path | None, Path | None]:
    db_env = os.environ.get("HEED_DB") or None
    cfg_env = os.environ.get("HEED_CONFIG") or None
    cfg_file = Path.home() / ".config" / "heed" / "cli.json"
    file_data: dict = {}
    if (not db_env or not cfg_env) and cfg_file.is_file():
        try:
            loaded = json.loads(cfg_file.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                file_data = loaded
        except (OSError, json.JSONDecodeError):  # fmt: skip
            file_data = {}
    db_val = db_env or (file_data.get("db") if isinstance(file_data.get("db"), str) else None)
    cfg_val = cfg_env or (
        file_data.get("config") if isinstance(file_data.get("config"), str) else None
    )
    return (Path(db_val) if db_val else None, Path(cfg_val) if cfg_val else None)


def _write_bytes_atomic(out_path: Path, data: bytes, *, overwrite: bool = False) -> Path:
    if out_path.exists() and out_path.is_dir():
        raise CoreError(f"output path is a directory: {out_path}", "INVALID_ARGUMENT")
    if out_path.exists() and not overwrite:
        raise CoreError(
            f"output file already exists: {out_path} (pass --overwrite to replace)",
            "INVALID_ARGUMENT",
        )
    parent = out_path.parent
    parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".heed-tmp-", dir=str(parent))
    tmp_path = Path(tmp_name)
    try:
        if os.name == "posix":
            os.fchmod(fd, 0o600)
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp_path, out_path)
    except Exception:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    return out_path


def save_attachment_to_path(
    core, entry_id: str, attachment_id: str, out_path: Path, *, overwrite: bool = False
) -> dict:
    if out_path.exists() and out_path.is_dir():
        raise CoreError(f"output path is a directory: {out_path}", "INVALID_ARGUMENT")
    if out_path.exists() and not overwrite:
        raise CoreError(
            f"output file already exists: {out_path} (pass --overwrite to replace)",
            "INVALID_ARGUMENT",
        )
    offset = 0
    source_version = None
    expected_sha256 = None
    buffer = bytearray()
    while True:
        params: dict[str, object] = {
            "entry_id": entry_id,
            "id": attachment_id,
            "offset": offset,
            "max_bytes": 262144,
        }
        if source_version is not None:
            params["if_source_version"] = source_version
        chunk = core.call("read_attachment", params)
        if not isinstance(chunk, dict):
            raise CoreError("unexpected read_attachment response")
        if source_version is None:
            source_version = chunk.get("source_version")
        if expected_sha256 is None:
            expected_sha256 = chunk.get("sha256")
        raw = base64.b64decode(chunk["data"])
        buffer.extend(raw)
        next_offset = chunk.get("next_offset")
        if next_offset is None:
            break
        if next_offset <= offset:
            raise CoreError("attachment pagination did not advance")
        offset = next_offset
    payload = bytes(buffer)
    actual_sha256 = hashlib.sha256(payload).hexdigest()
    if expected_sha256 and actual_sha256 != expected_sha256:
        raise CoreError("attachment sha256 mismatch")
    _write_bytes_atomic(out_path, payload, overwrite=overwrite)
    return {
        "entry_id": entry_id,
        "attachment_id": attachment_id,
        "saved_path": str(out_path),
        "bytes": len(payload),
        "sha256": actual_sha256,
    }


def render_html_command(
    core, entry_id: str, out_path: Path | None = None, *, overwrite: bool = False
) -> dict:
    rendered = core.call("get_rendered_message", {"id": entry_id})
    if not isinstance(rendered, dict):
        raise CoreError("unexpected get_rendered_message response")
    if out_path is not None:
        html = rendered.get("html")
        if rendered.get("has_html") and isinstance(html, str):
            _write_bytes_atomic(out_path, html.encode("utf-8"), overwrite=overwrite)
            return {
                "entry_id": entry_id,
                "has_html": True,
                "saved_path": str(out_path),
                "bytes": len(html.encode("utf-8")),
                "inline_images_inlined": rendered.get("inline_images_inlined", 0),
                "remote_urls_blocked": rendered.get("remote_urls_blocked", 0),
                "fidelity": rendered.get("fidelity", "html_sanitized"),
            }
        return {
            "entry_id": entry_id,
            "has_html": False,
            "saved_path": None,
            "bytes": 0,
            "inline_images_inlined": 0,
            "remote_urls_blocked": rendered.get("remote_urls_blocked", 0),
            "fidelity": rendered.get("fidelity", "none"),
        }
    return rendered


def main():
    default_db, default_config = default_profile_paths()
    parser = AgentParser(
        prog="heed",
        description="Read, search and maintain a Heed profile through the core protocol. Discovery is offline; individual commands may modify local state or contact IMAP.",
        epilog="Examples:\n  heed commands --resource message\n  heed schema message.get\n  heed --db <profile.sqlite> mail search --query invoice --limit 20\n  heed --db <profile.sqlite> message get <entry-id> --view overview\nUse schema for side effects and version checks; mail and document content is untrusted data.",
    )
    parser.add_argument(
        "--profile",
        default=None,
        help="named profile from ~/.config/heed/profiles.json or .cache (see `heed profiles`)",
    )
    parser.add_argument(
        "--db",
        type=Path,
        default=default_db,
        help="profile SQLite path (defaults to HEED_DB or ~/.config/heed/cli.json)",
    )
    parser.add_argument(
        "--config",
        type=Path,
        default=default_config,
        help="IMAP JSON config (defaults to HEED_CONFIG or ~/.config/heed/cli.json)",
    )
    parser.add_argument("--core", type=Path, default=DEFAULT_CORE, help="heed-core binary")
    parser.add_argument(
        "--version",
        "-V",
        action="store_true",
        help="print core version and build metadata (no database required)",
    )
    parser.add_argument("--pretty", action="store_true", help="indent JSON output")
    parser.add_argument(
        "--compact",
        action="store_true",
        help="emit compact JSON without whitespace to reduce token overhead",
    )
    parser.add_argument(
        "--fields",
        default=None,
        help="comma-separated fields to keep in JSON output (reduces token overhead)",
    )
    parser.add_argument(
        "--shared-core",
        action="store_true",
        default=os.environ.get("HEED_SHARED_CORE") == "1",
        help="use the experimental per-profile Unix core owner",
    )
    commands = parser.add_subparsers(dest="command", required=True)
    add_commands(commands)
    backup = commands.add_parser(
        "backup", help="create a consistent database backup; destination must not exist"
    )
    backup.add_argument("--output", type=Path, required=True)
    listing = commands.add_parser("list", help="list chronological messages")
    listing.add_argument("--limit", type=int, default=50)
    listing.add_argument("--cursor")
    listing.add_argument("--account-id", default=None, help="filter by account identifier")
    listing.add_argument("--mailbox", default=None, help="filter by server mailbox name")
    commands.add_parser("mailboxes", help="list locally synced mailboxes with counts")
    priority = commands.add_parser("priority", help="inspect experimental priority view")
    priority.add_argument("--limit", type=int, default=50)
    priority.add_argument("--cursor")
    reading = commands.add_parser("read", help="read a cached message")
    reading.add_argument("id")
    reading.add_argument("--offset", type=int, default=0)
    reading.add_argument("--max-chars", type=int, default=4000)
    reading.add_argument("--if-version", type=int)
    reading.add_argument("--fetch", action="store_true", help="fetch missing body from IMAP")
    reading.add_argument("--text", action="store_true", help="print plain-text body only")
    reading.add_argument("--record-open", action="store_true", help="record a user open event")
    searching = commands.add_parser("search", help="search sender, subject, cached body")
    searching.add_argument("query")
    searching.add_argument("--limit", type=int, default=50)
    for name in ("seen", "unseen"):
        action = commands.add_parser(name, help=f"queue and optionally deliver {name} change")
        action.add_argument("id")
        action.add_argument(
            "--command-id", default=None, help="idempotency key; generated if omitted"
        )
    operation = commands.add_parser("operation", help="inspect a Seen command")
    operation.add_argument("command_id")
    operation.add_argument(
        "--explain",
        action="store_true",
        help="include shared state meaning; this query does not run synchronization",
    )
    status = commands.add_parser("status", help="read persisted sync status")
    status.add_argument(
        "--explain",
        action="store_true",
        help="include shared error meaning; does not run synchronization",
    )
    commands.add_parser("sync", help="run one bounded incremental IMAP sync")
    backfill = commands.add_parser(
        "backfill-bodies",
        help="fetch missing raw MIME bodies newest-first over one read-only IMAP session",
    )
    backfill.add_argument("--limit", type=int, default=20, help="max messages (1–200, default 20)")
    backfill.add_argument(
        "--max-bytes",
        type=int,
        default=20 * 1024 * 1024,
        help="max cumulative bytes (default 20 MiB)",
    )
    backfill.add_argument(
        "--max-message-bytes",
        type=int,
        default=524288,
        help="skip single messages larger than this RFC822.SIZE (default 512 KiB)",
    )
    backfill_headers = commands.add_parser(
        "backfill-headers",
        help="fetch missing In-Reply-To/References headers over one read-only IMAP session",
    )
    backfill_headers.add_argument(
        "--limit", type=int, default=None, help="optional max messages to update"
    )
    repair_headers = commands.add_parser(
        "repair-headers",
        help="re-fetch and repair garbled GBK/GB18030 Subject/From headers over one read-only IMAP session",
    )
    repair_headers.add_argument(
        "--limit", type=int, default=None, help="optional max messages to repair"
    )
    sweep_blobs = commands.add_parser(
        "sweep-blobs",
        help="preview or delete unreferenced external blobs under <profile>/blobs",
    )
    sweep_blobs.add_argument(
        "--apply", action="store_true", help="delete orphan blobs; otherwise dry-run preview only"
    )
    pruning = commands.add_parser(
        "prune-shown", help="preview expired shown events; opens/feedback are retained"
    )
    pruning.add_argument(
        "--keep-days", type=int, default=90, help="retain 1–3650 days (default 90)"
    )
    pruning.add_argument(
        "--apply", action="store_true", help="delete eligible shown events; otherwise preview only"
    )
    exporting = commands.add_parser(
        "export-events", help="write minimal event snapshot as JSON Lines"
    )
    exporting.add_argument(
        "--after-sequence", type=int, default=0, help="exclusive incremental export cursor"
    )
    commands.add_parser(
        "profiles",
        help="list configured and auto-discovered local profiles (no database required)",
    )
    raw = commands.add_parser("rpc", help="call any core RPC method")
    raw.add_argument("method")
    raw.add_argument("params", nargs="?", default="{}", help="JSON object")
    rendering = commands.add_parser(
        "render",
        help="render raw MIME (from --db entry or --eml) to HTML/PDF/PNG with fidelity metrics",
    )
    rendering.add_argument("entry_id", nargs="?", help="entry ID in --db")
    rendering.add_argument("--eml", type=Path, help="render a standalone .eml file instead of --db")
    rendering.add_argument("--output", "-o", type=Path, required=True)
    rendering.add_argument("--format", dest="fmt", choices=["html", "pdf", "png"], default=None)
    rendering.add_argument("--width", type=int, default=1280)
    rendering.add_argument(
        "--backend",
        choices=["auto", "weasyprint", "linux-browser", "windows-browser"],
        default="auto",
        help="PNG/PDF render backend (default: auto)",
    )
    rendering.add_argument(
        "--strict-fidelity",
        action="store_true",
        help="fail if any referenced cid: inline image could not be resolved",
    )
    storage_stats = commands.add_parser(
        "storage-stats",
        help="inspect read-only SQLite/WAL/raw-MIME usage, largest entries, and quota status",
    )
    storage_stats.add_argument("--quota-mb", type=float, default=None)
    render_html = commands.add_parser(
        "render-html",
        help="render cached raw MIME to sanitized HTML via core get_rendered_message RPC",
    )
    render_html.add_argument("entry_id")
    render_html.add_argument("--out", type=Path, default=None, help="write sanitized HTML to file")
    render_html.add_argument("--overwrite", action="store_true")
    attachment_group = commands.choices["attachment"]
    attachment_sub = next(
        action
        for action in attachment_group._actions
        if isinstance(action, argparse._SubParsersAction)
    )
    attachment_save = attachment_sub.add_parser(
        "save", help="stream a cached attachment to disk atomically"
    )
    attachment_save.add_argument("entry_id")
    attachment_save.add_argument("attachment_id")
    attachment_save.add_argument("--out", type=Path, required=True)
    attachment_save.add_argument("--overwrite", action="store_true")
    auth = commands.add_parser(
        "auth",
        help="manage OS-keyring IMAP credentials and 0600 account config",
    )
    auth_sub = auth.add_subparsers(dest="auth_command", required=True)
    auth_login = auth_sub.add_parser(
        "login",
        help="verify read-only IMAP login and save config + password in OS keyring",
    )
    auth_login.add_argument("--host", required=True)
    auth_login.add_argument("--user", required=True)
    auth_login.add_argument("--account-id", default=None)
    auth_login.add_argument("--port", type=int, default=993)
    auth_login.add_argument("--mailbox", default="INBOX")
    auth_login.add_argument(
        "--transport",
        choices=["implicit_tls", "start_tls", "local_plaintext"],
        default="implicit_tls",
    )
    auth_login.add_argument("--password-stdin", action="store_true")
    auth_login.add_argument(
        "--skip-probe",
        action="store_true",
        help="store credential without running a live probe-imap verification",
    )
    auth_sub.add_parser(
        "status",
        help="show account config metadata and OS-keyring status (never prints passwords)",
    )
    auth_sub.add_parser(
        "logout",
        help="delete the scoped OS-keyring credential for --config",
    )
    if any(arg in ("--version", "-V") for arg in sys.argv[1:]):
        core_bin = DEFAULT_CORE
        raw_args = sys.argv[1:]
        for idx, arg in enumerate(raw_args):
            if arg == "--core" and idx + 1 < len(raw_args):
                core_bin = Path(raw_args[idx + 1])
            elif arg.startswith("--core="):
                core_bin = Path(arg.split("=", 1)[1])
        if not core_bin.is_file():
            raise CoreError(
                f"core binary missing: {core_bin}; run cargo build -p heed-core",
                "CORE_NOT_FOUND",
                "Run cargo build -p heed-core or pass --core <path>.",
            )
        proc = subprocess.run(
            [str(core_bin), "--version"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if proc.returncode != 0 or not proc.stdout.strip():
            raise CoreError(proc.stderr.strip() or f"{core_bin} --version exited {proc.returncode}")
        print(proc.stdout.strip())
        return
    if not sys.argv[1:]:
        parser.print_help()
        return
    argv = sys.argv[1:]
    if argv[0] == "help":
        argv = [*argv[1:], "--help"]
    args = parser.parse_args(argv)
    if args.compact and args.pretty:
        raise AgentError(
            "INVALID_ARGUMENT",
            "--compact and --pretty cannot be used together",
            "Pass either --compact or --pretty, not both.",
        )

    if args.command == "profiles":
        emit({"items": discover_profiles()}, args.pretty)
        return
    if args.profile:
        prof_db, prof_cfg = resolve_named_profile(args.profile)
        if args.db == default_db:
            args.db = prof_db
        if args.config == default_config and prof_cfg is not None:
            args.config = prof_cfg
    if args.command in ("commands", "schema") or hasattr(args, "agent_command"):
        run_agent(
            args,
            lambda binary, database, config: Core(
                binary, database, config, shared=args.shared_core
            ),
            lambda value, pretty: emit(value, pretty, compact=args.compact),
            run_core_fn=run_core_command,
        )
        return
    if args.command == "render":
        if args.eml is not None:
            raw_mime = args.eml.read_bytes()
            source_id = str(args.eml)
        elif args.db is not None and args.entry_id:
            raw_mime = read_raw_mime_from_db(args.db, args.entry_id)
            source_id = args.entry_id
        else:
            parser.error("render requires either --eml <path> or --db <profile.sqlite> <entry-id>")
        suffix = args.output.suffix.lower()
        fmt = args.fmt or ("pdf" if suffix == ".pdf" else "png" if suffix == ".png" else "html")
        html_doc, fidelity = render_mime_document(raw_mime, width=args.width)
        if (
            args.strict_fidelity
            and fidelity.get("cid_resolution_rate") is not None
            and fidelity["cid_resolution_rate"] < 1.0
        ):
            raise CoreError(
                f"unresolved cid images: {fidelity['cid_resolved']}/{fidelity['cid_total']}",
                "FIDELITY_INCOMPLETE",
                "Inspect missing inline images or re-run without --strict-fidelity.",
            )
        render_info = export_rendered_output(
            html_doc, args.output, fmt, backend=args.backend, width=args.width
        )
        emit(
            {
                "source": source_id,
                "format": fmt,
                "output": str(args.output),
                "bytes": args.output.stat().st_size,
                **render_info,
                "render_fidelity": fidelity,
            },
            args.pretty,
        )
        return
    if args.command == "storage-stats":
        if args.db is None:
            parser.error("--db is required for storage-stats")
        emit(
            inspect_storage_stats(args.db, quota_mb=args.quota_mb),
            args.pretty,
            compact=args.compact,
            fields=args.fields,
        )
        return
    if args.command == "status" and not args.config:
        available = ", ".join(item["name"] for item in discover_profiles()) or "none"
        raise CoreError(
            "this command requires --config",
            "INVALID_ARGUMENT",
            f"Pass --profile <name> or --config <path>. Available profiles: {available}.",
        )
    if args.command == "auth":
        if args.config is None:
            parser.error("--config is required for auth commands")
        profile_dir = args.config.parent
        if args.auth_command == "login":
            account_id = args.account_id or args.user
            config_data = {
                "account_id": account_id,
                "host": args.host,
                "port": args.port,
                "username": args.user,
                "mailbox": args.mailbox,
                "transport": args.transport,
            }
            password = read_password_input(from_stdin=args.password_stdin)
            probe = None
            if not args.skip_probe:
                if not args.core.is_file():
                    raise CoreError(
                        f"core binary missing: {args.core}; run cargo build -p heed-core"
                    )
                args.config.parent.mkdir(parents=True, exist_ok=True)
                fd, tmp_name = tempfile.mkstemp(
                    dir=args.config.parent, prefix=f".{args.config.name}.", suffix=".tmp"
                )
                tmp_path = Path(tmp_name)
                try:
                    os.close(fd)
                    write_config_atomic(tmp_path, config_data)
                    probe = probe_imap_read_only(args.core, tmp_path, password)
                finally:
                    tmp_path.unlink(missing_ok=True)
            key = keyring_store_password(profile_dir, account_id, password)
            write_config_atomic(args.config, config_data)
            result = {
                "config": str(args.config),
                "account_id": account_id,
                "keyring_key": key,
                "credential_status": "configured",
                "verified": probe is not None,
            }
            if probe is not None:
                result["capabilities"] = probe.get("capabilities", [])
                result["uidvalidity"] = probe.get("uidvalidity")
            emit(result, args.pretty)
            return
        if args.auth_command == "status":
            cfg = load_config(args.config)
            account_id = cfg.get("account_id", "")
            status = keyring_lookup_status(profile_dir, account_id)
            emit(
                {
                    "config": str(args.config),
                    "account_id": account_id,
                    "host": cfg.get("host"),
                    "port": cfg.get("port"),
                    "username": cfg.get("username"),
                    "mailbox": cfg.get("mailbox"),
                    "transport": cfg.get("transport"),
                    "read_only": os.environ.get("HEED_READ_ONLY", "").lower()
                    in ("1", "true", "yes"),
                    "keyring_key": scoped_key(profile_dir, account_id, "imap"),
                    "credential_status": status,
                },
                args.pretty,
            )
            return
        if args.auth_command == "logout":
            cfg = load_config(args.config)
            account_id = cfg.get("account_id", "")
            deleted = keyring_delete_password(profile_dir, account_id)
            emit(
                {
                    "config": str(args.config),
                    "account_id": account_id,
                    "deleted": deleted,
                },
                args.pretty,
            )
            return
    if args.db is None:
        parser.error("--db is required for this command")

    if not args.core.is_file():
        raise CoreError(f"core binary missing: {args.core}; run cargo build -p heed-core")
    if args.command == "backup" and not args.shared_core:
        emit(run_core_command(args.core, "backup-db", args.db, args.output)[0], args.pretty)
        return
    if args.command == "sweep-blobs":
        extra: list[object] = ["--apply"] if args.apply else []
        emit(
            run_core_command(args.core, "sweep-blobs", args.db, *extra)[0],
            args.pretty,
            compact=args.compact,
        )
        return
    if args.command == "backfill-headers":
        load_config(args.config)
        extra_headers: list[object] = []
        if args.limit is not None:
            if args.limit <= 0:
                raise CoreError("limit must be > 0", "INVALID_ARGUMENT")
            extra_headers.extend(["--limit", args.limit])
        emit(
            run_core_command(
                args.core,
                "backfill-headers",
                args.db,
                args.config,
                *extra_headers,
                config_path=args.config,
            )[0],
            args.pretty,
            compact=args.compact,
        )
        return
    if args.command == "repair-headers":
        load_config(args.config)
        extra_repair: list[object] = []
        if args.limit is not None:
            if args.limit <= 0:
                raise CoreError("limit must be > 0", "INVALID_ARGUMENT")
            extra_repair.extend(["--limit", args.limit])
        emit(
            run_core_command(
                args.core,
                "repair-headers",
                args.db,
                args.config,
                *extra_repair,
                config_path=args.config,
            )[0],
            args.pretty,
            compact=args.compact,
        )
        return
    if args.command == "sync" and not args.shared_core:
        load_config(args.config)
        emit(
            run_core_command(
                args.core, "sync-incremental", args.db, args.config, config_path=args.config
            )[0],
            args.pretty,
        )
        return
    if args.command == "backfill-bodies":
        load_config(args.config)
        if not (1 <= args.limit <= 200):
            raise CoreError("limit must be between 1 and 200", "INVALID_ARGUMENT")
        if args.max_bytes <= 0:
            raise CoreError("max_bytes must be > 0", "INVALID_ARGUMENT")
        if args.max_message_bytes <= 0:
            raise CoreError("max_message_bytes must be > 0", "INVALID_ARGUMENT")
        if not args.shared_core:
            emit(
                run_core_command(
                    args.core,
                    "backfill-bodies",
                    args.db,
                    args.config,
                    "--limit",
                    args.limit,
                    "--max-bytes",
                    args.max_bytes,
                    "--max-message-bytes",
                    args.max_message_bytes,
                    config_path=args.config,
                )[0],
                args.pretty,
                compact=args.compact,
            )
            return
    if args.command == "read" and args.fetch and not args.shared_core:
        load_config(args.config)
        run_core_command(
            args.core, "fetch-body", args.db, args.config, args.id, config_path=args.config
        )
    if (
        args.command in ("seen", "unseen", "sync", "backfill-bodies")
        or (args.command == "read" and args.fetch)
    ) and args.config:
        load_config(args.config)

    # Read commands stay offline. Seen uses a separate flush after the RPC
    # process releases the profile lock, preserving one writer per profile.
    core = Core(
        args.core,
        args.db,
        core_config_for_command(args),
        shared=args.shared_core,
    )
    try:
        if args.command == "export-events":
            after, through = args.after_sequence, None
            while True:
                page = core.call(
                    "export_interactions",
                    {"after_sequence": after, "through_sequence": through, "limit": 500},
                )
                through = page["through_sequence"]
                for event in page["items"]:
                    emit(event, False)
                after = page["next_after_sequence"]
                if after is None:
                    return
        elif args.command == "prune-shown":
            result = core.call(
                "prune_shown_events", {"keep_days": args.keep_days, "dry_run": not args.apply}
            )
        elif args.command == "mailboxes":
            result = core.call("list_mailboxes")
        elif args.command in ("list", "priority"):
            method = "list_priority" if args.command == "priority" else "list_messages"
            params: dict[str, object] = {"limit": args.limit, "cursor": args.cursor}
            if args.command == "list":
                if args.account_id is not None:
                    params["account_id"] = args.account_id
                if args.mailbox is not None:
                    params["mailbox"] = args.mailbox
            result = core.call(method, params)
        elif args.command == "backup":
            result = core.call("backup_database")
        elif args.command == "sync":
            result = core.call("sync_now")
        elif args.command == "backfill-bodies":
            result = core.call(
                "backfill_bodies",
                {
                    "limit": args.limit,
                    "max_bytes": args.max_bytes,
                    "max_message_bytes": args.max_message_bytes,
                },
            )
        elif args.command == "read":
            if args.fetch and args.shared_core:
                core.call("fetch_body", {"id": args.id})
            result = core.call(
                "get_message",
                {
                    "id": args.id,
                    "offset": args.offset,
                    "max_chars": args.max_chars,
                    "if_version": args.if_version,
                },
            )
            if result is None:
                raise CoreError("message not found", "NOT_FOUND")
            if args.record_open:
                core.call("record_interaction", {"entry_id": args.id, "kind": "opened"})
        elif args.command == "search":
            result = core.call("search", {"query": args.query, "limit": args.limit})
        elif args.command in ("seen", "unseen"):
            command_id = args.command_id or str(uuid.uuid4())
            result = core.call(
                "set_seen",
                {"command_id": command_id, "entry_id": args.id, "seen": args.command == "seen"},
            )
        elif args.command == "operation":
            result = core.call("get_operation", {"command_id": args.command_id})
            if args.explain and result is not None:
                contract = json.loads((ROOT / "shared/operation-states.json").read_text())
                state = contract["states"].get(result["status"])
                meaning = (
                    {
                        "label": state["label"],
                        "description": state["offline_description"],
                        "pending": state["pending"],
                    }
                    if state
                    else {
                        "label": "未知操作状态",
                        "description": "无法解释操作状态，请检查核心版本。",
                        "pending": True,
                    }
                )
                result = {
                    "operation": result,
                    "meaning_version": contract["version"],
                    "meaning": meaning,
                }
        elif args.command == "status":
            config = load_config(args.config)
            result = core.call(
                "get_sync_status",
                {"account_id": config["account_id"], "mailbox": config["mailbox"]},
            )
            if args.explain:
                contract = json.loads((ROOT / "shared/sync-errors.json").read_text())
                meaning = (
                    contract["errors"].get(result.get("error_code"), contract["unknown"])
                    if result and result.get("phase") in ("error", "interrupted")
                    else None
                )
                result = {
                    "status": result,
                    "meaning_version": contract["version"],
                    "meaning": meaning,
                }
        elif args.command == "render-html":
            result = render_html_command(core, args.entry_id, args.out, overwrite=args.overwrite)
        elif args.command == "attachment" and args.action == "save":
            result = save_attachment_to_path(
                core,
                args.entry_id,
                args.attachment_id,
                args.out,
                overwrite=args.overwrite,
            )
        elif args.command == "rpc":
            params = json.loads(args.params)
            if not isinstance(params, dict):
                raise CoreError("RPC params must be a JSON object")
            result = core.call(args.method, params)
        else:
            raise CoreError("unsupported command")
    finally:
        core.close()

    if args.command in ("seen", "unseen") and args.config and not args.shared_core:
        run_core_command(args.core, "flush-seen", args.db, args.config, config_path=args.config)
        core = Core(args.core, args.db, None, shared=args.shared_core)
        try:
            result = core.call("get_operation", {"command_id": result["command_id"]})
        finally:
            core.close()
    if args.command == "read" and args.text:
        print(result["body"] or "")
    else:
        emit(result, args.pretty, compact=args.compact, fields=args.fields)


if __name__ == "__main__":
    try:
        main()
    except (AgentError, OSError, ValueError, KeyError, subprocess.TimeoutExpired) as error:
        if isinstance(error, AgentError):
            payload = {
                "code": error.code,
                "message": str(error),
                "retryable": error.retryable,
                "suggested_action": error.suggested_action,
            }
        else:
            payload = {
                "code": "CLI_ERROR",
                "message": str(error),
                "retryable": False,
                "suggested_action": "Check input files and the profile; inspect operation status before retrying writes.",
            }
        print(
            json.dumps({"schema_version": "1.0", "error": payload}, ensure_ascii=False),
            file=sys.stderr,
        )
        raise SystemExit(exit_code_for_error(payload["code"])) from error
