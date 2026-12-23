#!/usr/bin/env python3
"""Opt-in Linux packaged GUI setup against an explicitly supplied real IMAP account.

No mailbox creation, append, deletion or SMTP. The opt-in --reading-seen mode
toggles one message via the GUI and verifies restoration of its original flags.
Private profile and encrypted Secret Service data are retained outside the
repository for follow-up.
Only allowlisted diagnostics and privacy-masked screenshots are published.
"""

import argparse
import base64
import datetime
import fcntl
import hashlib
import json
import os
import signal
import socket
import sqlite3
import ssl
import stat
import subprocess
import sys
import time
import urllib.request
from contextlib import closing
from pathlib import Path

from real_trial_reading import reading_trial, restore_trial_seen
from real_trial_recovery import finish_trial, offline_trial


def secret(path):
    info = path.lstat()
    if (
        not stat.S_ISREG(info.st_mode)
        or stat.S_IMODE(info.st_mode) != 0o600
        or info.st_uid != os.getuid()
    ):
        raise RuntimeError("credential_file_permissions")
    value = path.read_text().strip()
    if not value:
        raise RuntimeError("credential_file_empty")
    return value


def keyring_main(path, command):
    password = secret(path)
    daemon = subprocess.Popen(
        [
            "gnome-keyring-daemon",
            "--foreground",
            "--unlock",
            "--components=secrets",
            "--control-directory",
            str(Path(os.environ["XDG_RUNTIME_DIR"]) / "keyring-control"),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        daemon.stdin.write(password.encode())
        daemon.stdin.close()
        del password
        subprocess.run(
            ["gdbus", "wait", "--session", "--timeout", "15", "org.freedesktop.secrets"],
            check=True,
            timeout=20,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return subprocess.call(command)
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()
            daemon.wait()


def wait(action, code, seconds=45):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            value = action()
            if value:
                return value
        except OSError, RuntimeError, sqlite3.Error:
            pass
        time.sleep(0.2)
    raise RuntimeError(code)


def pids(executable):
    found = set()
    for item in Path("/proc").iterdir():
        if item.name.isdigit():
            try:
                if (item / "exe").resolve(strict=True) == executable:
                    found.add(int(item.name))
            except OSError:
                pass
    return found


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def record_tls(settings, report):
    with socket.create_connection((settings["host"], settings["port"]), timeout=15) as tcp:
        with ssl.create_default_context().wrap_socket(tcp, server_hostname=settings["host"]) as tls:
            cert = tls.getpeercert()
            chain = tls.get_verified_chain() if hasattr(tls, "get_verified_chain") else []
            report["tls"] = {
                "verified": True,
                "protocol": tls.version(),
                "cipher": tls.cipher()[0],
                "leaf_sha256": hashlib.sha256(tls.getpeercert(binary_form=True)).hexdigest(),
                "subject": cert.get("subject"),
                "issuer": cert.get("issuer"),
                "not_after": cert.get("notAfter"),
                "verified_chain_sha256": [hashlib.sha256(item).hexdigest() for item in chain],
            }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--private-root", type=Path, required=True)
    parser.add_argument("--credential-file", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument(
        "--resume",
        action="store_true",
        help="reuse this private trial profile without saving credentials again",
    )
    parser.add_argument(
        "--reading-seen",
        action="store_true",
        help="read/search one uncached message and verify a reversible single-message Seen round trip",
    )
    parser.add_argument(
        "--restore-seen",
        action="store_true",
        help="explicitly restore the one confirmed toggle recorded by an interrupted reading trial",
    )
    parser.add_argument(
        "--offline-recovery",
        action="store_true",
        help="isolated network only: cache/read/pending Seen/restart/export",
    )
    parser.add_argument(
        "--finish-recovery",
        action="store_true",
        help="confirm the offline operation, restore its original flag and export",
    )
    args = parser.parse_args()
    modes = [args.reading_seen, args.restore_seen, args.offline_recovery, args.finish_recovery]
    if any(modes) and not args.resume:
        parser.error("reading/restore requires --resume")
    if sum(modes) > 1:
        parser.error("choose one trial mode")
    needs_oracle = args.reading_seen or args.restore_seen or args.finish_recovery
    if args.offline_recovery:
        # Require an isolated namespace before bringing up its loopback. Never
        # change the host's routes or interfaces. WebDriver stays on loopback.
        host_namespace = os.environ.get("HEED_TRIAL_HOST_NET_NS")
        if not host_namespace or os.readlink("/proc/self/ns/net") == host_namespace:
            raise RuntimeError("offline_requires_private_network_namespace")
        links = json.loads(subprocess.check_output(["ip", "-json", "link"], text=True))
        if [link["ifname"] for link in links] != ["lo"]:
            raise RuntimeError("offline_requires_loopback_only")
        subprocess.run(
            ["ip", "link", "set", "lo", "up"],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        for family in ("-4", "-6"):
            if json.loads(subprocess.check_output(["ip", family, "-json", "route"], text=True)):
                raise RuntimeError("offline_requires_no_external_routes")
    repo = Path(__file__).resolve().parent.parent
    root = args.private_root.resolve(strict=True)
    if root.is_relative_to(repo) or stat.S_IMODE(root.stat().st_mode) != 0o700:
        raise RuntimeError("private_root_must_be_outside_repo_and_0700")
    credential = args.credential_file.resolve(strict=True)
    password = secret(credential)  # Read at process start; never print/serialize.
    settings = json.loads((root / "settings.json").read_text())
    if set(settings) != {"account_id", "host", "port", "username", "mailbox", "transport"}:
        raise RuntimeError("invalid_settings_fields")
    if settings["transport"] != "implicit_tls" or settings["mailbox"] != "INBOX":
        raise RuntimeError("trial_requires_implicit_tls_inbox")
    if "@" in settings["account_id"]:
        raise RuntimeError("use_a_nonidentifying_local_account_name")
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    package = args.package.resolve(strict=True)
    package_hash = hashlib.sha256(package.read_bytes()).hexdigest()
    report = {
        "provider": "163 test account",
        "started_utc": datetime.datetime.now(datetime.UTC).isoformat(),
        "package_sha256": package_hash,
        "real_account": True,
        "resume": args.resume,
        "gui_setup_saved": False,
        "actual_relaunch_observed": False,
        "sync_succeeded": False,
        "remote_mutations_requested": needs_oracle,
        "profile_retained_outside_repository": True,
    }
    if args.offline_recovery:
        report["isolated_network"] = {
            "loopback_only": True,
            "no_external_routes": True,
            "host_network_unchanged": True,
        }
    lock = (root / "trial.lock").open("a")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    extracted = root / ("package-" + package_hash[:16])
    if not extracted.exists():
        subprocess.run(
            ["dpkg-deb", "-x", str(package), str(extracted)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    app, core = extracted / "usr/bin/heed-desktop", extracted / "usr/bin/heed-core"
    if pids(app) or pids(core):
        raise RuntimeError("trial_process_already_running")
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("HEED_")
        and key
        not in {
            "DBUS_SESSION_BUS_ADDRESS",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "GNOME_KEYRING_CONTROL",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "SSLKEYLOGFILE",
        }
    }
    for name, sub in [
        ("XDG_DATA_HOME", "data"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_RUNTIME_DIR", "runtime"),
    ]:
        path = root / sub
        path.mkdir(mode=0o700, exist_ok=True)
        env[name] = str(path)
    profile = root / "data/dev.heed.mail"
    config = profile / "imap.json"
    if config.exists() != args.resume:
        raise RuntimeError("profile_state_does_not_match_resume_option")
    driver_port, native_port = free_port(), free_port()
    base = f"http://127.0.0.1:{driver_port}"
    session = None
    driver = None
    sync_watermark = 0

    def request(method, path, data=None):
        try:
            req = urllib.request.Request(
                base + path,
                method=method,
                data=None if data is None else json.dumps(data).encode(),
                headers={"Content-Type": "application/json"},
            )
            with urllib.request.urlopen(req, timeout=40) as response:
                value = json.load(response)["value"]
            if isinstance(value, dict) and "error" in value:
                raise RuntimeError("webdriver_failure")
            return value
        except Exception:
            # WebDriver error bodies can echo the submitted password or username.
            raise RuntimeError("webdriver_failure") from None

    def element(selector):
        result = request(
            "POST", f"/session/{session}/element", {"using": "css selector", "value": selector}
        )
        matches = [value for key, value in result.items() if key.startswith("element-")]
        if len(matches) != 1:
            raise RuntimeError("invalid_element_response")
        return matches[0]

    def get(selector, field="property/textContent"):
        return request("GET", f"/session/{session}/element/{element(selector)}/{field}")

    def click(selector):
        request("POST", f"/session/{session}/element/{element(selector)}/click", {})

    def fill(selector, value):
        target = element(selector)
        request("POST", f"/session/{session}/element/{target}/clear", {})
        if value:
            request("POST", f"/session/{session}/element/{target}/value", {"text": value})

    def execute(script, args=None):
        return request(
            "POST", f"/session/{session}/execute/sync", {"script": script, "args": args or []}
        )

    def capture(name):
        css = "#setup-form input[name=username],input[type=password],#message-list,#reader-subject,#reader-sender,#reader-date,#reader-body,#search-input,#banner,#export-path,#backup-path{visibility:hidden!important}"
        request(
            "POST",
            f"/session/{session}/execute/sync",
            {
                "script": "const s=document.createElement('style');s.id='trial-privacy';s.textContent=arguments[0];document.head.append(s)",
                "args": [css],
            },
        )
        try:
            request(
                "POST",
                f"/session/{session}/execute/async",
                {
                    "script": "const done=arguments[arguments.length-1];requestAnimationFrame(()=>requestAnimationFrame(()=>setTimeout(done,250)))",
                    "args": [],
                },
            )
            (artifacts / name).write_bytes(
                base64.b64decode(request("GET", f"/session/{session}/screenshot"))
            )
        finally:
            request(
                "POST",
                f"/session/{session}/execute/sync",
                {"script": "document.querySelector('#trial-privacy').remove()", "args": []},
            )

    def sync_state():
        with closing(sqlite3.connect(f"{(profile / 'heed.db').as_uri()}?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            row = db.execute(
                "SELECT phase, error_code, last_success_at FROM sync_status WHERE account_id=? AND mailbox=?",
                (settings["account_id"], settings["mailbox"]),
            ).fetchone()
            changes = db.execute(
                "SELECT count(*) FROM change_log WHERE sequence>? AND kind='sync_status_updated' AND entity_id=?",
                (sync_watermark, settings["account_id"]),
            ).fetchone()[0]
            # Each new attempt emits begin + finish. Never accept a persisted
            # idle/error from before this app launch, even within the same second.
            return row if row and row[0] in ("idle", "error") and changes >= 2 else None

    def sync_counts():
        with closing(sqlite3.connect(f"{(profile / 'heed.db').as_uri()}?mode=ro", uri=True)) as db:
            raw = db.execute(
                "SELECT last_report_json FROM sync_status WHERE account_id=? AND mailbox=?",
                (settings["account_id"], settings["mailbox"]),
            ).fetchone()[0]
            result = json.loads(raw)
            return {
                key: result[key]
                for key in ("inserted", "updated", "deactivated", "uidvalidity_reset")
            }

    def sync_sequence():
        with closing(sqlite3.connect(f"{(profile / 'heed.db').as_uri()}?mode=ro", uri=True)) as db:
            return db.execute("SELECT coalesce(max(sequence),0) FROM change_log").fetchone()[0]

    def start_session():
        nonlocal session, sync_watermark
        if (profile / "heed.db").exists():
            sync_watermark = sync_sequence()
        result = request(
            "POST",
            "/session",
            {"capabilities": {"alwaysMatch": {"tauri:options": {"application": str(app)}}}},
        )
        session = result["sessionId"]
        request("POST", f"/session/{session}/window/rect", {"width": 1100, "height": 760})

    def restart_session():
        nonlocal session
        previous_app, previous_core = pids(app), pids(core)
        request("DELETE", f"/session/{session}/window")
        try:
            request("DELETE", f"/session/{session}")
        except RuntimeError:
            pass
        session = None
        wait(lambda: not pids(app) and not pids(core), "recovery_close_timeout")
        start_session()
        wait(sync_state, "recovery_restart_sync_timeout", seconds=90)
        if pids(app) & previous_app or pids(core) & previous_core:
            raise RuntimeError("recovery_process_not_restarted")
        report["actual_relaunch_observed"] = True

    try:
        # Independent verified handshake records public certificate metadata only.
        if not args.offline_recovery:
            record_tls(settings, report)
        driver = subprocess.Popen(
            [
                "xvfb-run",
                "-a",
                "dbus-run-session",
                "--",
                sys.executable,
                str(Path(__file__).resolve()),
                "--keyring",
                str(credential),
                "tauri-driver",
                "--port",
                str(driver_port),
                "--native-port",
                str(native_port),
            ],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        wait(lambda: request("GET", "/status"), "driver_start_timeout")
        start_session()
        started = time.monotonic()
        if not args.resume:
            wait(lambda: get("#setup-pane", "displayed"), "setup_form_timeout")
            for name, value in settings.items():
                if name == "transport":
                    continue  # Default is implicit TLS, asserted below.
                target = element(f'#setup-form [name="{name}"]')
                request("POST", f"/session/{session}/element/{target}/clear", {})
                request("POST", f"/session/{session}/element/{target}/value", {"text": str(value)})
            if get('#setup-form [name="transport"]', "property/value") != "implicit_tls":
                raise RuntimeError("unexpected_transport")
            capture("setup-private.png")  # Password is still empty; username hidden.
            before = pids(app), pids(core)
            request(
                "POST",
                f"/session/{session}/element/{element('#setup-form [name=password]')}/value",
                {"text": password},
            )
            try:
                request(
                    "POST",
                    f"/session/{session}/actions",
                    {
                        "actions": [
                            {
                                "type": "key",
                                "id": "keyboard",
                                "actions": [
                                    {"type": "keyDown", "value": "\ue007"},
                                    {"type": "keyUp", "value": "\ue007"},
                                ],
                            }
                        ]
                    },
                )
            except RuntimeError:
                pass  # The real relaunch may close the WebDriver connection.
            wait(
                lambda: (
                    pids(app)
                    and pids(core)
                    and not pids(app) & before[0]
                    and not pids(core) & before[1]
                ),
                "relaunch_timeout",
            )
            report["actual_relaunch_observed"] = True
            saved = config.read_text()
            if (
                password in saved
                or json.loads(saved) != settings
                or stat.S_IMODE(config.stat().st_mode) != 0o600
            ):
                raise RuntimeError("saved_config_contract_failed")
            report["gui_setup_saved"] = True
        saved = config.read_text()
        if (
            password in saved
            or json.loads(saved) != settings
            or stat.S_IMODE(config.stat().st_mode) != 0o600
        ):
            raise RuntimeError("saved_config_contract_failed")
        report["config_matches_and_0600_without_password"] = True
        report["imap_password_override_used"] = False
        if not needs_oracle:
            del password
        state = wait(sync_state, "sync_result_timeout", seconds=90)
        report["initial_sync_seconds"] = round(time.monotonic() - started, 3)
        report["sync_succeeded"] = state[0] == "idle" and state[2] is not None
        report["new_completed_sync_observed"] = True
        report["sync_error_code"] = (
            state[1] if state[1] in ("imap_sync_failed", "imap_login_rejected") else None
        )
        if report["sync_succeeded"]:
            report["initial_sync_counts"] = sync_counts()
        if not args.resume:
            for pid in pids(app):
                os.kill(pid, signal.SIGTERM)
            try:
                request("DELETE", f"/session/{session}")
            except RuntimeError:
                pass
            session = None
            wait(lambda: not pids(app) and not pids(core), "relaunch_instance_shutdown_timeout")
            start_session()
        wait(lambda: get("#setup-pane", "property/hidden"), "configured_profile_timeout")
        fresh_state = wait(sync_state, "fresh_session_sync_timeout", seconds=90)
        report["fresh_session_sync_succeeded"] = (
            fresh_state[0] == "idle" and fresh_state[2] is not None
        )
        if fresh_state[0] != state[0]:
            raise RuntimeError("fresh_session_sync_result_changed")
        if report["sync_succeeded"]:
            wait(lambda: not get("#sync-button", "property/disabled"), "sync_button_timeout")
            sync_watermark = sync_sequence()
            repeated_started = time.monotonic()
            click("#sync-button")
            repeated = wait(sync_state, "repeat_sync_timeout", seconds=90)
            report["repeat_sync_seconds"] = round(time.monotonic() - repeated_started, 3)
            report["repeat_sync_succeeded"] = repeated[0] == "idle" and repeated[2] is not None
            if not report["repeat_sync_succeeded"]:
                raise RuntimeError("repeat_sync_failed")
            report["repeat_sync_counts"] = sync_counts()
        wait(
            lambda: (
                ("上次同步成功" if report["sync_succeeded"] else "同步失败") in get("#sync-state")
            ),
            "ui_sync_state_timeout",
        )
        if not get(".sync-details", "property/open"):
            click(".sync-details summary")
        capture("sync-private.png")
        with closing(sqlite3.connect(f"{(profile / 'heed.db').as_uri()}?mode=ro", uri=True)) as db:
            report["active_message_count"] = db.execute(
                "SELECT count(*) FROM mailbox_entries WHERE active=1"
            ).fetchone()[0]
        report["core_sha256"] = hashlib.sha256(core.read_bytes()).hexdigest()
        report["desktop_sha256"] = hashlib.sha256(app.read_bytes()).hexdigest()
        if needs_oracle:
            if not report["sync_succeeded"]:
                raise RuntimeError("reading_requires_successful_sync")
            trial = (
                finish_trial
                if args.finish_recovery
                else restore_trial_seen
                if args.restore_seen
                else reading_trial
            )
            trial(
                profile / "heed.db",
                root,
                settings,
                password,
                report,
                get=get,
                click=click,
                fill=fill,
                execute=execute,
                wait=wait,
                capture=capture,
            )
            del password
        if args.offline_recovery:
            if report["sync_succeeded"]:
                raise RuntimeError("offline_sync_unexpectedly_succeeded")
            offline_trial(
                profile / "heed.db",
                root,
                report,
                get=get,
                click=click,
                fill=fill,
                execute=execute,
                wait=wait,
                capture=capture,
                restart=restart_session,
            )
    except Exception as error:
        # Publish only our own fixed stage codes / exception class, never values.
        report["failure_type"] = type(error).__name__
        if type(error) is RuntimeError and str(error).replace("_", "").isalnum():
            report["failure_stage"] = str(error)
    finally:
        for executable in (app, core):
            for pid in pids(executable):
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
        if session:
            try:
                request("DELETE", f"/session/{session}")
            except RuntimeError:
                pass
        if driver:
            try:
                os.killpg(driver.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                driver.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(driver.pid, signal.SIGKILL)
                driver.wait()
        try:
            wait(lambda: not pids(app) and not pids(core), "process_shutdown_timeout", seconds=5)
        except RuntimeError:
            report["failure_stage"] = "process_shutdown_timeout"
            report["failure_type"] = "RuntimeError"
        report["processes_stopped"] = not pids(app) and not pids(core)
        report["finished_utc"] = datetime.datetime.now(datetime.UTC).isoformat()
        (artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report))
    succeeded = (
        report.get("offline_recovery", {}).get("completed")
        if args.offline_recovery
        else report["sync_succeeded"]
    )
    return 0 if succeeded and "failure_type" not in report else 1


if __name__ == "__main__":
    if sys.argv[1:2] == ["--keyring"]:
        raise SystemExit(keyring_main(Path(sys.argv[2]), sys.argv[3:]))
    try:
        raise SystemExit(main())
    except Exception as error:
        print(json.dumps({"failure_type": type(error).__name__, "diagnostics_redacted": True}))
        raise SystemExit(1)
