#!/usr/bin/env python3
import hashlib
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import heed_auth


class HeedAuthTests(unittest.TestCase):
    def test_scoped_key_matches_rust_credential_store_format(self):
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp)
            canonical = os.path.realpath(profile)
            expected_p = hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:24]
            expected_a = hashlib.sha256(b"demo-imap").hexdigest()[:24]
            self.assertEqual(
                heed_auth.scoped_key(profile, "demo-imap", "imap"),
                f"v1:{expected_p}:imap:{expected_a}",
            )

    def test_envelope_round_trip_and_legacy_plaintext(self):
        encoded = heed_auth.encode_password_envelope("s3cr3t-value")
        self.assertEqual(heed_auth.decode_password_envelope(encoded), "s3cr3t-value")
        self.assertEqual(heed_auth.decode_password_envelope("plain-legacy"), "plain-legacy")
        with self.assertRaises(ValueError):
            heed_auth.decode_password_envelope(
                json.dumps({"version": 2, "kind": "password", "secret": "x"})
            )

    def test_write_config_atomic_creates_0600_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "imap.json"
            heed_auth.write_config_atomic(
                path,
                {
                    "account_id": "acct",
                    "host": "imap.example.test",
                    "port": 993,
                    "username": "user@example.test",
                    "mailbox": "INBOX",
                    "transport": "implicit_tls",
                },
            )
            self.assertEqual(json.loads(path.read_text())["account_id"], "acct")
            if os.name == "posix":
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_keyring_store_refuses_plaintext_fallback_when_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(heed_auth, "_secret_tool_path", return_value=None):
                with self.assertRaises(RuntimeError):
                    heed_auth.keyring_store_password(Path(tmp), "acct", "secret")
                self.assertEqual(heed_auth.keyring_lookup_status(Path(tmp), "acct"), "unavailable")

    def test_keyring_lookup_status_distinguishes_missing_and_silent_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(
                heed_auth, "_secret_tool_path", return_value="/usr/bin/secret-tool"
            ):
                silent_err = mock.Mock(returncode=1, stdout="", stderr="")
                with mock.patch("subprocess.run", return_value=silent_err):
                    self.assertEqual(
                        heed_auth.keyring_lookup_status(Path(tmp), "acct"), "unavailable"
                    )
                absent = mock.Mock(returncode=1, stdout="", stderr="secret-tool: no such object")
                with mock.patch("subprocess.run", return_value=absent):
                    self.assertEqual(heed_auth.keyring_lookup_status(Path(tmp), "acct"), "missing")

    def test_cli_online_config_gating_for_rpc_fetch_body(self):
        import importlib.util
        from types import SimpleNamespace

        spec = importlib.util.spec_from_file_location(
            "heed_cli_mod", Path(__file__).with_name("heed-cli.py")
        )
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        cfg = Path("/tmp/imap.json")
        self.assertEqual(
            mod.core_config_for_command(
                SimpleNamespace(command="rpc", method="fetch_body", config=cfg, shared_core=False)
            ),
            cfg,
        )
        self.assertIsNone(
            mod.core_config_for_command(
                SimpleNamespace(
                    command="rpc", method="list_messages", config=cfg, shared_core=False
                )
            )
        )
        self.assertIsNone(
            mod.core_config_for_command(
                SimpleNamespace(command="rpc", method="fetch_body", config=None, shared_core=False)
            )
        )
        self.assertEqual(
            mod.core_config_for_command(
                SimpleNamespace(command="seen", method=None, config=cfg, shared_core=True)
            ),
            cfg,
        )
        self.assertIsNone(
            mod.core_config_for_command(
                SimpleNamespace(command="seen", method=None, config=cfg, shared_core=False)
            )
        )

    def test_semantic_exit_codes(self):
        import importlib.util

        spec = importlib.util.spec_from_file_location(
            "heed_cli_mod", Path(__file__).with_name("heed-cli.py")
        )
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        self.assertEqual(mod.exit_code_for_error("INVALID_ARGUMENT"), 2)
        self.assertEqual(mod.exit_code_for_error("INVALID_CONFIG"), 2)
        self.assertEqual(mod.exit_code_for_error("NOT_FOUND"), 3)
        self.assertEqual(mod.exit_code_for_error("READ_ONLY_MODE"), 4)
        self.assertEqual(mod.exit_code_for_error("ONLINE_REQUIRED"), 4)
        self.assertEqual(mod.exit_code_for_error("PROFILE_IN_USE"), 5)
        self.assertEqual(mod.exit_code_for_error("CORE_BUSY"), 5)
        self.assertEqual(mod.exit_code_for_error("REMOTE_TIMEOUT"), 6)
        self.assertEqual(mod.exit_code_for_error("LOCAL_TASK_TIMEOUT"), 6)
        self.assertEqual(mod.exit_code_for_error("imap_deadline_exceeded"), 6)
        self.assertEqual(mod.exit_code_for_error("CORE_ERROR"), 1)

    def test_probe_imap_uses_password_stdin_without_env(self):
        captured: dict = {}

        def fake_run(cmd, **kwargs):
            captured["cmd"] = cmd
            captured["env"] = kwargs["env"]
            captured["input"] = kwargs["input"]
            return mock.Mock(returncode=0, stdout='{"capabilities":[]}', stderr="")

        with mock.patch.dict(os.environ, {"HEED_IMAP_PASSWORD": "leaked-env"}, clear=False):
            with mock.patch("subprocess.run", side_effect=fake_run):
                result = heed_auth.probe_imap_read_only(
                    Path("/bin/heed-core"), Path("/tmp/imap.json"), "stdin-secret"
                )
        self.assertEqual(result, {"capabilities": []})
        self.assertEqual(captured["cmd"][-1], "--password-stdin")
        self.assertEqual(captured["input"], "stdin-secret\n")
        self.assertNotIn("HEED_IMAP_PASSWORD", captured["env"])
        self.assertEqual(captured["env"]["HEED_READ_ONLY"], "1")

    def test_run_core_command_pipes_password_and_shared_core_routing(self):
        import importlib.util
        from types import SimpleNamespace

        spec = importlib.util.spec_from_file_location(
            "heed_cli_mod", Path(__file__).with_name("heed-cli.py")
        )
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        captured: list[dict] = []

        def fake_run(cmd, **kwargs):
            captured.append({"cmd": cmd, "env": kwargs["env"], "input": kwargs["input"]})
            return mock.Mock(returncode=0, stdout="{}\n", stderr="")

        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "imap.json"
            cfg.write_text(json.dumps({"account_id": "acct"}))
            with mock.patch.dict(os.environ, {"HEED_IMAP_PASSWORD": "env-secret"}, clear=False):
                with mock.patch("subprocess.run", side_effect=fake_run):
                    mod.run_core_command(
                        Path("/bin/heed-core"),
                        "sync-incremental",
                        Path(tmp) / "db",
                        cfg,
                        config_path=cfg,
                    )
                    mod.run_core_command(
                        Path("/bin/heed-core"), "backup-db", Path(tmp) / "db", Path(tmp) / "bak"
                    )

        self.assertIn("--password-stdin", captured[0]["cmd"])
        self.assertEqual(captured[0]["input"], "env-secret\n")
        self.assertNotIn("HEED_IMAP_PASSWORD", captured[0]["env"])
        self.assertNotIn("--password-stdin", captured[1]["cmd"])
        self.assertIsNone(captured[1]["input"])

        cfg_path = Path("/tmp/imap.json")
        self.assertEqual(
            mod.core_config_for_command(
                SimpleNamespace(
                    command="sync", method=None, config=cfg_path, shared_core=True, fetch=False
                )
            ),
            cfg_path,
        )
        self.assertEqual(
            mod.core_config_for_command(
                SimpleNamespace(
                    command="read", method=None, config=cfg_path, shared_core=True, fetch=True
                )
            ),
            cfg_path,
        )
        self.assertIsNone(
            mod.core_config_for_command(
                SimpleNamespace(
                    command="read", method=None, config=cfg_path, shared_core=True, fetch=False
                )
            ),
        )
        self.assertEqual(
            mod.core_config_for_command(
                SimpleNamespace(
                    command="backfill-bodies",
                    method=None,
                    config=cfg_path,
                    shared_core=True,
                    fetch=False,
                )
            ),
            cfg_path,
        )
        self.assertIsNone(
            mod.core_config_for_command(
                SimpleNamespace(
                    command="backfill-bodies",
                    method=None,
                    config=cfg_path,
                    shared_core=False,
                    fetch=False,
                )
            ),
        )

        # Verify backfill-headers and sweep-blobs invoke expected core commands
        captured.clear()
        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "imap.json"
            cfg.write_text(json.dumps({"account_id": "acct"}))
            with mock.patch.dict(os.environ, {"HEED_IMAP_PASSWORD": "env-secret"}, clear=False):
                with mock.patch("subprocess.run", side_effect=fake_run):
                    mod.run_core_command(
                        Path("/bin/heed-core"),
                        "backfill-headers",
                        Path(tmp) / "db",
                        cfg,
                        "--limit",
                        50,
                        config_path=cfg,
                    )
                    mod.run_core_command(
                        Path("/bin/heed-core"), "sweep-blobs", Path(tmp) / "db", "--apply"
                    )
        self.assertEqual(captured[0]["cmd"][1], "backfill-headers")
        self.assertIn("--password-stdin", captured[0]["cmd"])
        self.assertNotIn("HEED_IMAP_PASSWORD", captured[0]["env"])
        self.assertEqual(captured[1]["cmd"][1], "sweep-blobs")
        self.assertIn("--apply", captured[1]["cmd"])
        self.assertNotIn("--password-stdin", captured[1]["cmd"])

    def test_mailboxes_and_list_mailbox_cli_args(self):
        import importlib.util
        import io
        import sys
        from contextlib import redirect_stdout

        spec = importlib.util.spec_from_file_location(
            "heed_cli_mod", Path(__file__).with_name("heed-cli.py")
        )
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        calls: list[tuple] = []

        class FakeCore:
            def __init__(self, *_args, **_kwargs):
                pass

            def call(self, method, params=None):
                calls.append((method, params))
                return {"items": []}

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmp:
            fake_core = Path(tmp) / "heed-core"
            fake_core.write_text("")
            db_path = Path(tmp) / "heed.db"
            with mock.patch.object(mod, "Core", FakeCore):
                with mock.patch.object(
                    sys,
                    "argv",
                    ["heed", "--core", str(fake_core), "--db", str(db_path), "mailboxes"],
                ):
                    with redirect_stdout(io.StringIO()):
                        mod.main()
                with mock.patch.object(
                    sys,
                    "argv",
                    [
                        "heed",
                        "--core",
                        str(fake_core),
                        "--db",
                        str(db_path),
                        "list",
                        "--limit",
                        "15",
                        "--account-id",
                        "acct-1",
                        "--mailbox",
                        "INBOX",
                    ],
                ):
                    with redirect_stdout(io.StringIO()):
                        mod.main()

        self.assertEqual(calls[0], ("list_mailboxes", None))
        self.assertEqual(
            calls[1],
            (
                "list_messages",
                {"limit": 15, "cursor": None, "account_id": "acct-1", "mailbox": "INBOX"},
            ),
        )


if __name__ == "__main__":
    unittest.main()
