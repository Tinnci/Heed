"""Offline discovery and corrective guidance; no database, accounts or network."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from heed_agent import AgentError, contract, validate
from script_modules import load_script

CLI = Path(__file__).with_name("heed-cli.py")


class GuidanceTests(unittest.TestCase):
    def test_script_loading_preserves_names_and_fresh_state(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "standalone-script.py"
            path.write_text("values = []\n")
            first = load_script("isolated_fixture", path)
            first.values.append("first run")
            second = load_script("isolated_fixture", path)
            self.assertEqual(second.__name__, "isolated_fixture")
            self.assertEqual(second.values, [])
            path.write_text("raise ValueError('fixture failure')\n")
            with self.assertRaisesRegex(ValueError, "fixture failure"):
                load_script("isolated_fixture", path)

    def test_scoped_catalog_and_help_need_no_database_or_core(self):
        result = subprocess.run(
            [sys.executable, str(CLI), "commands", "--resource", "message"],
            capture_output=True,
            text=True,
            check=True,
        )
        data = json.loads(result.stdout)
        self.assertTrue(data["commands"])
        self.assertTrue(all(item["name"].startswith("message.") for item in data["commands"]))
        self.assertEqual(data["rpc_methods"], [])
        help_result = subprocess.run(
            [sys.executable, str(CLI), "message", "get", "--help"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn("heed schema message.get", help_result.stdout)
        alias = subprocess.run(
            [sys.executable, str(CLI), "help", "message", "get"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertEqual(alias.stdout, help_result.stdout)

    def test_all_schema_parameters_have_descriptions(self):
        for name, spec in contract()["commands"].items():
            for key, prop in spec["inputSchema"]["properties"].items():
                self.assertTrue(prop.get("description"), (name, key))

    def test_invalid_limits_provide_a_specific_correction(self):
        schema = contract()["commands"]["message.list"]["inputSchema"]
        with self.assertRaises(AgentError) as caught:
            validate({"limit": 0}, schema)
        self.assertIn("between 1 and 100", caught.exception.suggested_action)
        self.assertFalse(caught.exception.retryable)
        result = subprocess.run(
            [sys.executable, str(CLI), "message", "list", "--limit", "bad"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
        self.assertIn("--help", json.loads(result.stderr)["error"]["suggested_action"])


if __name__ == "__main__":
    unittest.main()
