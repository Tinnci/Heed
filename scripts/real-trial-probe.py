#!/usr/bin/env python3
"""Read-only real-account ID compatibility probe; emits allowlisted facts only."""

import argparse
import imaplib
import json
import ssl
from pathlib import Path

from script_modules import load_script

trial = load_script("trial", Path(__file__).with_name("real-trial-setup.py"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--settings", type=Path, required=True)
    parser.add_argument("--credential-file", type=Path, required=True)
    args = parser.parse_args()
    password = trial.secret(args.credential_file)
    settings = json.loads(args.settings.read_text())
    if settings["transport"] != "implicit_tls" or settings["mailbox"] != "INBOX":
        raise RuntimeError("invalid_trial_scope")
    report = {"provider": "163 test account", "read_only": True, "login_ok": False}
    connection = None
    stage = "connect"
    try:
        connection = imaplib.IMAP4_SSL(
            settings["host"], settings["port"], ssl_context=ssl.create_default_context(), timeout=20
        )
        stage = "login"
        connection.login(settings["username"], password)
        del password
        report["login_ok"] = True
        stage = "capability"
        status, data = connection.capability()
        if status != "OK":
            raise RuntimeError("capability_failed")
        report["id_advertised"] = b"ID" in b" ".join(data).upper().split()

        def examine():
            try:
                status, data = connection.select("INBOX", readonly=True)
                return {
                    "status": status if status in ("OK", "NO", "BAD") else "other",
                    "unsafe_login": b"unsafe login"
                    in b" ".join(v for v in data if isinstance(v, bytes)).lower(),
                    "message_count": int(data[0]) if status == "OK" else None,
                }
            except imaplib.IMAP4.error as error:
                return {
                    "status": "error",
                    "unsafe_login": "unsafe login" in str(error).lower(),
                    "message_count": None,
                }

        stage = "examine_without_id"
        report["without_id"] = examine()
        if report["id_advertised"]:
            stage = "id"
            imaplib.Commands["ID"] = ("AUTH", "SELECTED")
            status, _ = connection._simple_command("ID", '("name" "Heed" "version" "0.1.0")')
            report["id_ok"] = status == "OK"
            stage = "examine_after_id"
            report["after_id"] = examine()
    except Exception as error:
        report.update(failure_stage=stage, failure_type=type(error).__name__)
    finally:
        if connection:
            try:
                connection.logout()
            except Exception:
                connection.shutdown()
        print(json.dumps(report))
    return 0 if report.get("after_id", report.get("without_id", {})).get("status") == "OK" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(json.dumps({"failure_type": type(error).__name__, "diagnostics_redacted": True}))
        raise SystemExit(1)
