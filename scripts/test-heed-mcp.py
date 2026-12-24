#!/usr/bin/env python3
"""Unit tests for Heed stdio MCP adapter (without requiring optional mcp package)."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import patch

import heed_mcp


def _build_registered(default_db: str = "/tmp/profile.sqlite") -> dict[str, object]:
    registered: dict[str, object] = {}

    class FakeFastMCP:
        def __init__(self, _name: str) -> None:
            pass

        def tool(self):
            def decorator(fn):
                registered[fn.__name__] = fn
                return fn

            return decorator

    fake_mcp = types.ModuleType("mcp")
    fake_server = types.ModuleType("mcp.server")
    fake_fastmcp = types.ModuleType("mcp.server.fastmcp")
    fake_fastmcp.FastMCP = FakeFastMCP  # type: ignore[attr-defined]
    with patch.dict(
        sys.modules,
        {
            "mcp": fake_mcp,
            "mcp.server": fake_server,
            "mcp.server.fastmcp": fake_fastmcp,
        },
    ):
        heed_mcp.build_server(default_db=default_db)
    return registered


class HeedMcpTests(unittest.TestCase):
    def test_resolve_heed_cmd_prefers_env_then_path_then_checkout_script(self) -> None:
        with patch.dict(os.environ, {"HEED_BIN": "/opt/custom/heed"}, clear=False):
            self.assertEqual(heed_mcp._resolve_heed_cmd(), ["/opt/custom/heed"])

        with patch.dict(os.environ, {}, clear=True):
            with patch.object(heed_mcp.shutil, "which", return_value="/usr/local/bin/heed"):
                self.assertEqual(heed_mcp._resolve_heed_cmd(), ["/usr/local/bin/heed"])

        with patch.dict(os.environ, {}, clear=True):
            with patch.object(heed_mcp.shutil, "which", return_value=None):
                cmd = heed_mcp._resolve_heed_cmd()
                self.assertEqual(cmd[0], sys.executable)
                self.assertEqual(Path(cmd[1]).name, "heed-cli.py")

    def test_call_heed_passes_flags_and_handles_timeout(self) -> None:
        seen_cmds: list[list[str]] = []

        def fake_run(cmd: list[str], **_kwargs):
            seen_cmds.append(cmd)
            return subprocess.CompletedProcess(
                args=cmd,
                returncode=0,
                stdout=json.dumps({"ok": True, "count": 2}),
                stderr="",
            )

        with patch.object(heed_mcp, "_resolve_heed_cmd", return_value=["heed"]):
            with patch.object(heed_mcp.subprocess, "run", side_effect=fake_run):
                res = heed_mcp._call_heed(
                    ["mail", "search", "--query=DEMO-PROJECT"],
                    db_path="/tmp/profile.sqlite",
                    shared_core=True,
                )
                self.assertTrue(res["ok"])
                self.assertEqual(
                    seen_cmds[0],
                    [
                        "heed",
                        "--db",
                        "/tmp/profile.sqlite",
                        "--shared-core",
                        "mail",
                        "search",
                        "--query=DEMO-PROJECT",
                    ],
                )

            with patch.object(
                heed_mcp.subprocess,
                "run",
                side_effect=subprocess.TimeoutExpired(cmd=["heed"], timeout=30),
            ):
                err = heed_mcp._call_heed(["storage-stats"])
                self.assertFalse(err["ok"])
                self.assertEqual(err["error"]["code"], "CLI_TIMEOUT")
                self.assertTrue(err["error"]["retryable"])

    def test_call_heed_normalizes_errors_and_prefers_stdout_json(self) -> None:
        with patch.object(heed_mcp, "_resolve_heed_cmd", return_value=["heed"]):
            # Non-zero exit with stderr warning + structured JSON on stdout
            with patch.object(
                heed_mcp.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(
                    args=["heed"],
                    returncode=1,
                    stdout=json.dumps(
                        {"ok": False, "error": {"code": "NOT_FOUND", "message": "missing"}}
                    ),
                    stderr="warning: deprecation notice\n",
                ),
            ):
                res = heed_mcp._call_heed(["message", "get", "--", "abc"])
                self.assertFalse(res["ok"])
                self.assertEqual(res["error"]["code"], "NOT_FOUND")

            # Non-zero exit with structured CLI error envelope (no `ok` key)
            with patch.object(
                heed_mcp.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(
                    args=["heed"],
                    returncode=1,
                    stdout="",
                    stderr=json.dumps(
                        {
                            "schema_version": "1.0",
                            "error": {
                                "code": "PROFILE_IN_USE",
                                "message": "profile locked",
                                "retryable": True,
                            },
                        }
                    ),
                ),
            ):
                res = heed_mcp._call_heed(["conversation", "list", "acct"])
                self.assertFalse(res["ok"])
                self.assertEqual(res["error"]["code"], "PROFILE_IN_USE")
                self.assertTrue(res["error"]["retryable"])

            # Non-zero exit with JSON object missing `ok`
            with patch.object(
                heed_mcp.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(
                    args=["heed"],
                    returncode=2,
                    stdout="",
                    stderr=json.dumps({"message": "bad input"}),
                ),
            ):
                res = heed_mcp._call_heed(["sync"])
                self.assertFalse(res["ok"])
                self.assertEqual(res["error"]["code"], "CLI_ERROR")
                self.assertEqual(res["error"]["message"], "bad input")

            # Zero exit with JSON array (e.g. legacy `heed search`) -> {"items": [...]}
            with patch.object(
                heed_mcp.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(
                    args=["heed"],
                    returncode=0,
                    stdout=json.dumps([{"id": "1"}]),
                    stderr="",
                ),
            ):
                res = heed_mcp._call_heed(["search", "hi"])
                self.assertEqual(res, {"items": [{"id": "1"}]})

            # Zero exit with scalar non-dict JSON payload
            with patch.object(
                heed_mcp.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(
                    args=["heed"],
                    returncode=0,
                    stdout="42",
                    stderr="",
                ),
            ):
                res = heed_mcp._call_heed(["storage-stats"])
                self.assertFalse(res["ok"])
                self.assertEqual(res["error"]["code"], "CLI_ERROR")

    def test_call_heed_passes_config_and_read_only_env(self) -> None:
        captured: dict = {}

        def fake_run(cmd: list[str], **kwargs):
            captured["cmd"] = cmd
            captured["env"] = kwargs.get("env")
            captured["timeout"] = kwargs.get("timeout")
            return subprocess.CompletedProcess(
                args=cmd,
                returncode=0,
                stdout=json.dumps({"inserted": 0}),
                stderr="",
            )

        with patch.object(heed_mcp, "_resolve_heed_cmd", return_value=["heed"]):
            with patch.object(heed_mcp.subprocess, "run", side_effect=fake_run):
                res = heed_mcp._call_heed(
                    ["sync"],
                    db_path="/tmp/profile.sqlite",
                    config_path="/tmp/imap.json",
                    extra_env={"HEED_READ_ONLY": "1"},
                    timeout=60,
                )
                self.assertEqual(res["inserted"], 0)
                self.assertEqual(
                    captured["cmd"],
                    ["heed", "--db", "/tmp/profile.sqlite", "--config", "/tmp/imap.json", "sync"],
                )
                self.assertEqual(captured["env"]["HEED_READ_ONLY"], "1")
                self.assertEqual(captured["timeout"], 60)

    def test_build_server_validates_inputs_and_prevents_flag_injection(self) -> None:
        registered = _build_registered()

        for tool_name in (
            "heed_mail_search",
            "heed_message_get",
            "heed_message_content",
            "heed_message_batch_get",
            "heed_message_evidence",
            "heed_conversation_list",
            "heed_conversation_get",
            "heed_attachment_get",
            "heed_render_message",
            "heed_storage_stats",
            "heed_mailboxes",
            "heed_render_html",
            "heed_runtime_status",
            "heed_backfill_bodies",
            "heed_sync_once",
        ):
            self.assertIn(tool_name, registered)

        # mail_search forwards optional filters and rejects inverted time ranges
        bad_range = registered["heed_mail_search"]("report", since=200, before=100)  # type: ignore[operator]
        self.assertFalse(bad_range["ok"])
        self.assertEqual(bad_range["error"]["code"], "INVALID_ARGUMENT")

        with patch.object(heed_mcp, "_call_heed", return_value={"items": []}) as mocked:
            registered["heed_mail_search"](  # type: ignore[operator]
                "report",
                limit=5,
                sender="alice@example.test",
                since=100,
                before=200,
                unread=True,
                cursor="c1",
                fields="id,subject",
                compact=True,
            )
            self.assertEqual(
                mocked.call_args.args[0],
                [
                    "--compact",
                    "mail",
                    "search",
                    "--query=report",
                    "--limit=5",
                    "--sender=alice@example.test",
                    "--since=100",
                    "--before=200",
                    "--unread",
                    "--cursor=c1",
                    "--fields=id,subject",
                ],
            )

        # mailboxes and runtime_status enforce read-only mode
        with patch.object(heed_mcp, "_call_heed", return_value={"items": []}) as mocked:
            registered["heed_mailboxes"]()  # type: ignore[operator]
            self.assertEqual(mocked.call_args.args[0], ["mailboxes"])
            self.assertEqual(mocked.call_args.kwargs["extra_env"], {"HEED_READ_ONLY": "1"})

        # render_html validates entry_id, confines out to HEED_RENDER_OUT_DIR, and enforces read-only
        bad_render = registered["heed_render_html"]("-bad")  # type: ignore[operator]
        self.assertFalse(bad_render["ok"])
        self.assertEqual(bad_render["error"]["code"], "INVALID_ARGUMENT")

        with patch.dict(os.environ, {}, clear=False):
            os.environ.pop("HEED_RENDER_OUT_DIR", None)
            unset_out = registered["heed_render_html"]("entry-1", out="/tmp/out.html")  # type: ignore[operator]
            self.assertFalse(unset_out["ok"])
            self.assertEqual(unset_out["error"]["code"], "INVALID_ARGUMENT")

        import tempfile

        with tempfile.TemporaryDirectory() as base_dir:
            escaped_path = str(Path(base_dir) / ".." / "escape.html")
            valid_path = Path(base_dir) / "nested" / "out.html"
            with patch.dict(os.environ, {"HEED_RENDER_OUT_DIR": base_dir}, clear=False):
                bad_out = registered["heed_render_html"]("entry-1", out=escaped_path)  # type: ignore[operator]
                self.assertFalse(bad_out["ok"])
                self.assertEqual(bad_out["error"]["code"], "INVALID_ARGUMENT")

                with patch.object(
                    heed_mcp, "_call_heed", return_value={"has_html": True}
                ) as mocked:
                    registered["heed_render_html"]("entry-1", out=str(valid_path))  # type: ignore[operator]
                    self.assertEqual(
                        mocked.call_args.args[0],
                        ["render-html", f"--out={valid_path.resolve()}", "--", "entry-1"],
                    )
                    self.assertEqual(mocked.call_args.kwargs["extra_env"], {"HEED_READ_ONLY": "1"})

        with patch.object(heed_mcp, "_call_heed", return_value={"read_only": True}) as mocked:
            registered["heed_runtime_status"]()  # type: ignore[operator]
            self.assertEqual(mocked.call_args.args[0], ["rpc", "get_runtime_status"])
            self.assertEqual(mocked.call_args.kwargs["extra_env"], {"HEED_READ_ONLY": "1"})

        bad_limit = registered["heed_backfill_bodies"]("/tmp/imap.json", limit=500)  # type: ignore[operator]
        self.assertFalse(bad_limit["ok"])
        self.assertEqual(bad_limit["error"]["code"], "INVALID_ARGUMENT")

        bad_msg_cap = registered["heed_backfill_bodies"](  # type: ignore[operator]
            "/tmp/imap.json", max_message_bytes=0
        )
        self.assertFalse(bad_msg_cap["ok"])
        self.assertEqual(bad_msg_cap["error"]["code"], "INVALID_ARGUMENT")

        with patch.object(heed_mcp, "_call_heed", return_value={"fetched": 0}) as mocked:
            registered["heed_backfill_bodies"](  # type: ignore[operator]
                "/tmp/imap.json", limit=10, max_bytes=1024, max_message_bytes=256, timeout=30
            )
            self.assertEqual(
                mocked.call_args.args[0],
                [
                    "backfill-bodies",
                    "--limit=10",
                    "--max-bytes=1024",
                    "--max-message-bytes=256",
                ],
            )
            self.assertEqual(mocked.call_args.kwargs["extra_env"], {"HEED_READ_ONLY": "1"})
            self.assertEqual(mocked.call_args.kwargs["timeout"], 30)
            self.assertFalse(mocked.call_args.kwargs["shared_core"])

        shared_registered: dict[str, object] = {}

        class FakeSharedMCP:
            def __init__(self, _name: str) -> None:
                pass

            def tool(self):
                def decorator(fn):
                    shared_registered[fn.__name__] = fn
                    return fn

                return decorator

        with patch.object(heed_mcp, "build_server", wraps=heed_mcp.build_server):
            with patch.dict(
                "sys.modules",
                {"mcp.server.fastmcp": type("M", (), {"FastMCP": FakeSharedMCP})},
            ):
                heed_mcp.build_server(shared_core=True)
        with patch.object(heed_mcp, "_call_heed", return_value={"fetched": 0}) as mocked:
            shared_registered["heed_backfill_bodies"]("/tmp/imap.json")  # type: ignore[operator]
            self.assertTrue(mocked.call_args.kwargs["shared_core"])
            self.assertEqual(mocked.call_args.kwargs["extra_env"], {"HEED_READ_ONLY": "1"})

        # sync_once rejects out-of-range timeout instead of silently clamping
        err = registered["heed_sync_once"]("/tmp/imap.json", timeout=999)  # type: ignore[operator]
        self.assertFalse(err["ok"])
        self.assertEqual(err["error"]["code"], "INVALID_ARGUMENT")

        # sync_once blocks read_only=False unless HEED_MCP_ALLOW_WRITE=1
        with patch.dict(heed_mcp.os.environ, {}, clear=False):
            heed_mcp.os.environ.pop("HEED_MCP_ALLOW_WRITE", None)
            blocked = registered["heed_sync_once"]("/tmp/imap.json", read_only=False)  # type: ignore[operator]
            self.assertFalse(blocked["ok"])
            self.assertEqual(blocked["error"]["code"], "READ_ONLY_MODE")

        with patch.dict(heed_mcp.os.environ, {"HEED_MCP_ALLOW_WRITE": "1"}, clear=False):
            with patch.object(heed_mcp, "_call_heed", return_value={"inserted": 0}) as mocked:
                allowed = registered["heed_sync_once"]("/tmp/imap.json", read_only=False)  # type: ignore[operator]
                self.assertEqual(allowed, {"inserted": 0})
                self.assertIsNone(mocked.call_args.kwargs["extra_env"])

        # batch_get validates entry_ids bounds, leading '-', view, and max_chars
        self.assertEqual(
            registered["heed_message_batch_get"]([])["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_message_batch_get"]([f"id-{i}" for i in range(101)])["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_message_batch_get"](["--fields"])["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_message_batch_get"](["abc"], max_chars=40000)["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_message_get"]("-h")["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_message_get"]("abc", view="bad")["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_render_message"]("/tmp/out.html")["error"]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )
        self.assertEqual(
            registered["heed_render_message"]("/tmp/out.html", entry_id="abc", eml="/tmp/a.eml")[
                "error"
            ]["code"],  # type: ignore[operator]
            "INVALID_ARGUMENT",
        )

        # Valid calls use --flag=value and -- before positional IDs
        calls: list[tuple[list[str], dict]] = []

        def fake_call(args, **kwargs):
            calls.append((args, kwargs))
            return {"ok": True}

        with patch.object(heed_mcp, "_call_heed", side_effect=fake_call):
            registered["heed_mail_search"]("-urgent", limit=10)  # type: ignore[operator]
            registered["heed_message_batch_get"](
                ["id1", "id2"], view="metadata", max_chars=2000, fields="subject"
            )  # type: ignore[operator]
            registered["heed_sync_once"]("/tmp/imap.json", timeout=60)  # type: ignore[operator]

        self.assertEqual(calls[0][0], ["mail", "search", "--query=-urgent", "--limit=10"])
        self.assertEqual(
            calls[1][0],
            [
                "--compact",
                "message",
                "batch-get",
                "--view=metadata",
                "--max-chars=2000",
                "--fields=subject",
                "--",
                "id1",
                "id2",
            ],
        )
        self.assertEqual(calls[2][0], ["sync"])
        self.assertEqual(calls[2][1]["timeout"], 60)
        self.assertEqual(calls[2][1]["extra_env"], {"HEED_READ_ONLY": "1"})


if __name__ == "__main__":
    unittest.main()
