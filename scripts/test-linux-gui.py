#!/usr/bin/env python3
"""Exercise the packaged Linux WebView with a synthetic offline or loopback IMAP profile."""

import argparse
import base64
import hashlib
import json
import os
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from contextlib import ExitStack
from http.client import RemoteDisconnected
from pathlib import Path

from gui_actions import key_actions
from gui_fetch_completeness import boundaries as fetch_boundaries
from gui_fetch_completeness import exercise as exercise_fetch_completeness
from gui_keyboard import exercise_keyboard
from gui_mail_list import exercise as exercise_mail_list
from gui_mail_list import seed_entries as mail_list_entries
from gui_online import (
    PASSWORD,
    exercise_network_recovery,
    exercise_online,
    exercise_wrong_password,
    local_mailbox,
    network_proxy,
)
from gui_reader import exercise as exercise_reader
from gui_retention import exercise_retention, seed_retention, verify_retention_persisted
from gui_shell import exercise as exercise_shell
from gui_shell import exercise_sync as exercise_sync_control
from gui_sync_history import SyncHistoryProbe, seed_sync_history
from gui_theme import ThemeProbe
from gui_visual import exercise as exercise_visual
from gui_zoom import exercise as exercise_zoom
from profile_gui_checks import inspect_core_profile, snapshot


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for(action, description):
    deadline = time.monotonic() + 30
    last = None
    while time.monotonic() < deadline:
        try:
            value = action()
            if value:
                return value
        except (urllib.error.URLError, RuntimeError, RemoteDisconnected) as error:
            last = error
        time.sleep(0.2)
    raise RuntimeError(f"timed out: {description}; {last}")


def executable_pids(executable):
    found = set()
    for process in Path("/proc").iterdir():
        if not process.name.isdigit():
            continue
        try:
            if (process / "exe").resolve(strict=True) == executable:
                found.add(int(process.name))
        except OSError, RuntimeError:
            pass
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument(
        "--artifacts", type=Path, required=True, help="new directory for log, screenshot and report"
    )
    parser.add_argument("--width", type=int, default=1100)
    parser.add_argument("--height", type=int, default=760)
    parser.add_argument(
        "--local-imap-port",
        type=int,
        help="synthetic heed account on 127.0.0.1 only; never a real server",
    )
    parser.add_argument(
        "--network-recovery",
        action="store_true",
        help="inject loopback FETCH disconnects and verify automatic GUI recovery",
    )
    parser.add_argument(
        "--native-credentials",
        action="store_true",
        help="recover a missing password using a disposable native keyring",
    )
    parser.add_argument(
        "--wrong-password-recovery",
        action="store_true",
        help="after native recovery, verify bad-password replacement and correction",
    )
    parser.add_argument(
        "--initial-setup",
        action="store_true",
        help="start without config and submit the real account setup form",
    )
    parser.add_argument(
        "--credential-store-unavailable",
        action="store_true",
        help="deny Secret Service access on the private bus and verify offline save failure",
    )
    parser.add_argument(
        "--event-retention",
        action="store_true",
        help="seed old synthetic events and verify actual GUI cleanup and preservation",
    )
    parser.add_argument(
        "--keyboard",
        action="store_true",
        help="offline keyboard navigation, help, search and unread acceptance",
    )
    parser.add_argument(
        "--theme",
        action="store_true",
        help="dual theme and storage/keyboard checks plus offline regression",
    )
    parser.add_argument(
        "--theme-setup",
        action="store_true",
        help="with --theme, inspect real fresh setup in both themes without credentials",
    )
    parser.add_argument(
        "--sync-history",
        action="store_true",
        help="offline persisted sync error, dual themes and core recovery",
    )
    parser.add_argument(
        "--fetch-completeness",
        action="store_true",
        help="synthetic partial FETCH OK, cached MIME and automatic recovery",
    )
    parser.add_argument(
        "--explicit-profile",
        action="store_true",
        help="exercise HEED_PROFILE_DIR with a protected synthetic default profile",
    )
    parser.add_argument(
        "--config-override-error",
        choices=("missing", "invalid", "missing-fields", "invalid-fields"),
        help="offline GUI with unusable external config",
    )
    parser.add_argument(
        "--mail-list",
        action="store_true",
        help="React list: 125 real cached/uncached rows, pagination, themes, focus and events",
    )
    parser.add_argument(
        "--mail-list-long-name",
        action="store_true",
        help="with --mail-list, use a long synthetic mailbox name",
    )
    parser.add_argument(
        "--visual-comparison",
        choices=("before", "after"),
        help="with --mail-list, fixed-view synthetic visual comparison",
    )
    parser.add_argument(
        "--zoom-audit",
        choices=("before", "after"),
        help="isolated native page-zoom matrix; no product zoom interface",
    )
    parser.add_argument("--zoom-widths", type=int, nargs="+", default=[720, 900, 1100, 1440, 1920])
    parser.add_argument(
        "--gtk-scale",
        type=int,
        choices=(1, 2),
        default=1,
        help="integer GTK scale for --zoom-audit only",
    )
    args = parser.parse_args()
    if args.zoom_audit and any(
        (
            args.mail_list,
            args.local_imap_port,
            args.theme,
            args.keyboard,
            args.explicit_profile,
            args.sync_history,
            args.event_retention,
            args.fetch_completeness,
            args.theme_setup,
            args.credential_store_unavailable,
            args.native_credentials,
        )
    ):
        parser.error("--zoom-audit is a separate synthetic offline scenario")
    if args.gtk_scale != 1 and not args.zoom_audit:
        parser.error("--gtk-scale requires --zoom-audit")
    if len(set(args.zoom_widths)) != len(args.zoom_widths) or any(
        w not in [720, 900, 1100, 1440, 1920] for w in args.zoom_widths
    ):
        parser.error("--zoom-widths must select audit matrix widths")
    if args.mail_list_long_name and not args.mail_list:
        parser.error("--mail-list-long-name requires --mail-list")
    if args.visual_comparison and not args.mail_list:
        parser.error("--visual-comparison requires --mail-list")
    if args.mail_list and any(
        (
            args.local_imap_port,
            args.theme,
            args.keyboard,
            args.sync_history,
            args.explicit_profile,
            args.event_retention,
            args.fetch_completeness,
            args.credential_store_unavailable,
            args.native_credentials,
            args.initial_setup,
            args.network_recovery,
            args.wrong_password_recovery,
            args.theme_setup,
        )
    ):
        parser.error("--mail-list is a separate synthetic offline scenario")
    if (
        args.explicit_profile
        and not args.initial_setup
        and any(
            (
                args.local_imap_port,
                args.theme,
                args.keyboard,
                args.sync_history,
                args.event_retention,
                args.fetch_completeness,
                args.credential_store_unavailable,
                args.native_credentials,
                args.network_recovery,
                args.wrong_password_recovery,
                args.theme_setup,
            )
        )
    ):
        parser.error("--explicit-profile is a separate offline scenario")
    if args.config_override_error and (not args.explicit_profile or args.initial_setup):
        parser.error("--config-override-error requires offline --explicit-profile")
    if args.fetch_completeness and any(
        (
            args.local_imap_port,
            args.theme,
            args.keyboard,
            args.sync_history,
            args.event_retention,
            args.credential_store_unavailable,
            args.native_credentials,
        )
    ):
        parser.error("--fetch-completeness is a separate synthetic scenario")
    if args.sync_history and (
        args.local_imap_port
        or args.theme
        or args.keyboard
        or args.event_retention
        or args.credential_store_unavailable
    ):
        parser.error("--sync-history is a separate offline scenario")
    if args.theme_setup and not args.theme:
        parser.error("--theme-setup requires --theme")
    if args.theme and (
        args.local_imap_port
        or args.keyboard
        or args.event_retention
        or args.credential_store_unavailable
    ):
        parser.error("--theme is a separate offline scenario")
    if args.keyboard and (
        args.local_imap_port or args.event_retention or args.credential_store_unavailable
    ):
        parser.error("--keyboard is a separate offline scenario")
    if args.credential_store_unavailable and args.local_imap_port:
        parser.error("--credential-store-unavailable is an offline scenario")
    if args.event_retention and (args.local_imap_port or args.credential_store_unavailable):
        parser.error("--event-retention is a separate offline scenario")
    if args.initial_setup and (not args.native_credentials or args.wrong_password_recovery):
        parser.error(
            "--initial-setup requires --native-credentials and excludes --wrong-password-recovery"
        )
    if args.wrong_password_recovery and not args.native_credentials:
        parser.error("--wrong-password-recovery requires --native-credentials")
    if args.native_credentials and (not args.local_imap_port or args.network_recovery):
        parser.error(
            "--native-credentials requires --local-imap-port and excludes --network-recovery"
        )
    if args.network_recovery and not args.local_imap_port:
        parser.error("--network-recovery requires --local-imap-port")
    if args.width < 720 or args.height < 500:
        parser.error("window must be at least 720 by 500")
    package = args.package.resolve(strict=True)
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    with package.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    with ExitStack() as stack:
        temporary = stack.enter_context(tempfile.TemporaryDirectory(prefix="heed-gui-"))
        root = Path(temporary)
        extracted = root / "package"
        subprocess.run(["dpkg-deb", "-x", str(package), str(extracted)], check=True)
        core = extracted / "usr/bin/heed-core"
        app = extracted / "usr/bin/heed-desktop"
        default_profile = root / "data/dev.heed.mail"
        profile = root / "selected profile/资料" if args.explicit_profile else default_profile
        profile.mkdir(parents=True)
        if args.explicit_profile:
            default_profile.mkdir(parents=True)
            # A fallback would fail to open this database; never use real data.
            (default_profile / "heed.db").write_bytes(b"synthetic default must not be opened")
            (default_profile / "imap.json").write_text(
                '{"account_id":"do-not-open-default","mailbox":"INBOX"}'
            )
            default_before = snapshot(default_profile)
        fixture = root / "fixture.json"
        fixture.write_text(
            json.dumps(
                {
                    "account_id": "gui-test",
                    "mailbox": "INBOX",
                    "uidvalidity": 7,
                    "uidnext": 3,
                    "complete": True,
                    "entries": [
                        {
                            "uid": 1,
                            "internal_date": 1700000000,
                            "sender": "test@example.test",
                            "subject": "Packaged GUI probe",
                            "body": "Offline WebView body"
                            + (
                                "\n" + "\n".join(["Theme scrolling content"] * 80)
                                if args.theme
                                else ""
                            ),
                            "flags": [],
                        },
                        {
                            "uid": 2,
                            "internal_date": 1700000001,
                            "sender": "other@example.test",
                            "subject": "Unrelated message",
                            "body": "Different cached content"
                            + (
                                "\n" + "\n".join(["Keyboard scroll line"] * 80)
                                if args.keyboard
                                else ""
                            ),
                            "flags": ["\\Seen"] if args.keyboard else [],
                        },
                    ],
                }
            )
        )
        if args.mail_list or args.zoom_audit:
            data = json.loads(fixture.read_text())
            data.update(entries=mail_list_entries(), uidnext=126)
            if args.mail_list_long_name:
                data["mailbox"] = "很长的合成邮箱名称 / " * 12
            fixture.write_text(json.dumps(data))
        if not args.local_imap_port and not args.theme_setup and not args.fetch_completeness:
            subprocess.run(
                [str(core), "sync-fixture", str(profile / "heed.db"), str(fixture)],
                check=True,
                capture_output=True,
            )
        retention_seed = seed_retention(profile / "heed.db") if args.event_retention else None
        if args.sync_history:
            seed_sync_history(profile / "heed.db")
        # Account identity only: no server credentials, worker or network connection.
        config = profile / "imap.json"
        config.write_text(json.dumps({"account_id": "gui-test", "mailbox": "INBOX"}))
        if args.mail_list_long_name:
            config.write_text(json.dumps({"account_id": "gui-test", "mailbox": data["mailbox"]}))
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
            }
        }
        for name, directory in [
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_RUNTIME_DIR", "runtime"),
        ]:
            path = root / directory
            path.mkdir(mode=0o700, exist_ok=True)
            env[name] = str(path)
        if args.zoom_audit:
            probe = root / "zoom-probe.so"
            source = Path(__file__).with_name("gui_zoom_probe.c").resolve()
            flags = subprocess.check_output(
                ["pkg-config", "--cflags", "--libs", "webkit2gtk-4.1"], text=True
            ).split()
            subprocess.run(
                [
                    "cc",
                    "-shared",
                    "-fPIC",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-o",
                    str(probe),
                    str(source),
                    *flags,
                ],
                check=True,
            )
            zoom_control, zoom_report = root / "zoom-request", root / "zoom-native.json"
            zoom_control.write_text("")
            zoom_run = os.urandom(16).hex()
            zoom_owner = root / "zoom-owner"
            env.update(
                LD_PRELOAD=str(probe),
                GDK_SCALE=str(args.gtk_scale),
                GDK_DPI_SCALE="1",
                HEED_GUI_ZOOM_EXE=str(app),
                HEED_GUI_ZOOM_REQUEST=str(zoom_control),
                HEED_GUI_ZOOM_REPORT=str(zoom_report),
                HEED_GUI_ZOOM_OWNER=str(zoom_owner),
                HEED_GUI_ZOOM_RUN=zoom_run,
            )
        if args.explicit_profile:
            env["HEED_PROFILE_DIR"] = str(profile)
        if args.local_imap_port:
            mailbox = stack.enter_context(local_mailbox(args.local_imap_port))
            proxy = (
                stack.enter_context(network_proxy(args.local_imap_port))
                if args.network_recovery
                else None
            )
            config.write_text(
                json.dumps(
                    {
                        "account_id": "gui-test",
                        "mailbox": mailbox.name,
                        "host": "127.0.0.1",
                        "port": proxy.server_address[1] if proxy else args.local_imap_port,
                        "username": "heed",
                        "transport": "local_plaintext",
                    }
                )
            )
            if not args.native_credentials:
                env["HEED_IMAP_PASSWORD"] = PASSWORD
            env["HEED_POLL_SECONDS"] = "2"
        if args.fetch_completeness:
            fetch_evidence = {}
            fetch_server = stack.enter_context(
                fetch_boundaries.endpoint([1, 2, 3], 4, fetch_evidence)
            )
            fetch_boundaries.configuration(profile, fetch_server)
            env["HEED_IMAP_PASSWORD"] = fetch_boundaries.environment()["HEED_IMAP_PASSWORD"]
            env["HEED_POLL_SECONDS"] = "3600"
        if args.initial_setup or args.theme_setup:
            config.unlink()  # Remove only this harness-created synthetic config, before startup.
            if args.explicit_profile and args.initial_setup:
                profile.rmdir()  # The actual desktop must create its new private root.
        if args.config_override_error:
            config.unlink()
            external = root / "external-config.json"
            if args.config_override_error == "invalid":
                external.write_text("invalid JSON")
            if args.config_override_error == "missing-fields":
                external.write_text(json.dumps({"account_id": "blocked", "mailbox": "INBOX"}))
            if args.config_override_error == "invalid-fields":
                external.write_text(
                    json.dumps(
                        {
                            "account_id": "blocked",
                            "mailbox": "INBOX",
                            "host": "localhost",
                            "port": 0,
                            "username": "blocked",
                            "transport": "unknown",
                        }
                    )
                )
            env["HEED_IMAP_CONFIG"] = str(external)
            external_before = external.read_bytes() if external.exists() else None
        if args.explicit_profile and not args.initial_setup:
            for invalid in ("", "relative-profile"):
                rejected = subprocess.run(
                    [str(app)],
                    cwd=root,
                    env={**env, "HEED_PROFILE_DIR": invalid},
                    capture_output=True,
                    timeout=10,
                )
                assert rejected.returncode == 2, (
                    "invalid profile must fail before starting the desktop"
                )
                assert b"HEED_PROFILE_DIR must be a nonempty absolute path" in rejected.stderr
            assert not (profile / "webview").exists()
        process_evidence = {}
        driver_port, native_port = port(), port()
        base = f"http://127.0.0.1:{driver_port}"
        session = None

        def request(method, path, data=None):
            payload = None if data is None else json.dumps(data).encode()
            req = urllib.request.Request(
                base + path,
                data=payload,
                method=method,
                headers={"Content-Type": "application/json"},
            )
            try:
                with urllib.request.urlopen(req, timeout=40) as response:
                    result = json.load(response)["value"]
            except urllib.error.HTTPError as error:
                raise RuntimeError(error.read().decode()) from error
            if isinstance(result, dict) and "error" in result:
                raise RuntimeError(str(result))
            return result

        def element(selector):
            result = request(
                "POST", f"/session/{session}/element", {"using": "css selector", "value": selector}
            )
            return result["element-6066-11e4-a52e-4f735466cecf"]

        def get(selector, suffix="property/textContent"):
            return request("GET", f"/session/{session}/element/{element(selector)}/{suffix}")

        def click(selector):
            # Follow the visible product route for low-frequency tools.
            if selector in ("#theme-select", "#export-button", "#password-button") and not get(
                "#tools-dialog", "property/open"
            ):
                click("#tools-button")
                wait_for(lambda: get("#tools-dialog", "property/open"), "tools dialog")
            section = {
                "#backup-start": "#backup-section",
                "#export-start": "#event-export-section",
            }.get(selector)
            if section and not get(section, "property/open"):
                click(section + " summary")
            # Expanded maintenance sections can put later actions outside the
            # dialog's scrollport. Reveal the target, then keep the real native
            # WebDriver click (including interactability/disabled checks).
            request(
                "POST",
                f"/session/{session}/execute/sync",
                {
                    "script": "document.querySelector(arguments[0]).scrollIntoView({block:'nearest',inline:'nearest'});",
                    "args": [selector],
                },
            )
            request("POST", f"/session/{session}/element/{element(selector)}/click", {})

        def row_count():
            return len(
                request(
                    "POST",
                    f"/session/{session}/elements",
                    {"using": "css selector", "value": ".message-row"},
                )
            )

        def search(query):
            target = element("#search-input")
            request("POST", f"/session/{session}/element/{target}/clear", {})
            if query:
                request("POST", f"/session/{session}/element/{target}/value", {"text": query})
            click("#search-form button")

        def set_value(selector, value):
            target = element(selector)
            request("POST", f"/session/{session}/element/{target}/clear", {})
            request("POST", f"/session/{session}/element/{target}/value", {"text": value})

        def capture(name):
            time.sleep(0.3)
            (artifacts / name).write_bytes(
                base64.b64decode(request("GET", f"/session/{session}/screenshot"))
            )

        def focus_owned_window():
            # WebDriver key/pointer injection does not activate the X11
            # toplevel. Focus only this disposable app's verified window;
            # do not override document.hasFocus or the shown tracker.
            owned = executable_pids(app)
            assert len(owned) == 1, owned
            app_pid = next(iter(owned))
            process_env = dict(
                item.split(b"=", 1)
                for item in Path(f"/proc/{app_pid}/environ").read_bytes().split(b"\0")
                if b"=" in item
            )
            focus_env = {
                **env,
                **{
                    name: process_env[name.encode()].decode()
                    for name in ("DISPLAY", "XAUTHORITY")
                    if name.encode() in process_env
                },
            }
            windows = (
                subprocess.check_output(
                    [
                        "xdotool",
                        "search",
                        "--onlyvisible",
                        "--pid",
                        str(app_pid),
                        "--name",
                        "^Heed$",
                    ],
                    env=focus_env,
                    timeout=10,
                )
                .decode()
                .split()
            )
            assert len(windows) == 1, windows
            assert subprocess.check_output(
                ["xdotool", "getwindowpid", windows[0]], env=focus_env, timeout=10
            ).decode().strip() == str(app_pid)
            subprocess.run(
                ["xdotool", "windowfocus", "--sync", windows[0]],
                env=focus_env,
                timeout=10,
                check=True,
            )
            wait_for(
                lambda: request(
                    "POST",
                    f"/session/{session}/execute/sync",
                    {"script": "return document.hasFocus()", "args": []},
                ),
                "native disposable window focus",
            )
            return app_pid, windows

        theme_probe = (
            ThemeProbe(request, lambda: session, get, click, wait_for, capture, profile / "heed.db")
            if args.theme or args.wrong_password_recovery
            else None
        )
        history_probe = (
            SyncHistoryProbe(
                request, lambda: session, get, click, wait_for, capture, profile / "heed.db"
            )
            if args.sync_history
            else None
        )
        driver_command = [
            "tauri-driver",
            "--port",
            str(driver_port),
            "--native-port",
            str(native_port),
        ]
        if args.native_credentials:
            driver_command = [
                sys.executable,
                str(Path(__file__).with_name("gui-keyring-session.py").resolve()),
                *driver_command,
            ]
        bus_command = ["dbus-run-session"]
        if args.credential_store_unavailable:
            bus_config = root / "denied-secrets.conf"
            bus_config.write_text(
                "<busconfig><include>/usr/share/dbus-1/session.conf</include>"
                '<policy context="default"><deny send_destination="org.freedesktop.secrets"/>'
                "</policy></busconfig>"
            )
            bus_command += ["--config-file", str(bus_config)]
        with (artifacts / "driver.log").open("w") as log:
            screen_args = (
                ["--server-args=-screen 0 4000x2200x24 -dpi 96"] if args.zoom_audit else []
            )
            driver = subprocess.Popen(
                ["xvfb-run", "-a", *screen_args, *bus_command, "--", *driver_command],
                env=env,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
                umask=0o022,
            )
            try:
                wait_for(lambda: request("GET", "/status"), "driver startup")
                result = request(
                    "POST",
                    "/session",
                    {"capabilities": {"alwaysMatch": {"tauri:options": {"application": str(app)}}}},
                )
                session = result["sessionId"]
                request(
                    "POST",
                    f"/session/{session}/window/rect",
                    {"width": args.width, "height": args.height},
                )
                profile_marker = "selected-profile" if args.explicit_profile else "default-profile"
                request(
                    "POST",
                    f"/session/{session}/execute/sync",
                    {
                        "script": "localStorage.setItem('heed-profile-probe', arguments[0]);",
                        "args": [profile_marker],
                    },
                )
                if args.explicit_profile and args.initial_setup:
                    assert profile.stat().st_mode & 0o777 == 0o700
                    assert (profile / "webview").stat().st_mode & 0o777 == 0o700
                if args.config_override_error:
                    wait_for(
                        lambda: "HEED_IMAP_CONFIG" in get("#sync-guidance"),
                        "external config correction guidance",
                    )
                    assert not get("#setup-pane", "displayed")
                    setup = {
                        "account_id": "blocked",
                        "host": "localhost",
                        "port": 143,
                        "username": "blocked",
                        "mailbox": "INBOX",
                        "transport": "local_plaintext",
                        "password": "synthetic-never-saved",
                    }
                    refusal = request(
                        "POST",
                        f"/session/{session}/execute/async",
                        {
                            "script": "const done=arguments[arguments.length-1];window.__TAURI_INTERNALS__.invoke('configure_account',{setup:arguments[0]}).then(()=>done('unexpected success')).catch(e=>done(String(e)));",
                            "args": [setup],
                        },
                    )
                    assert "HEED_IMAP_CONFIG" in refusal
                    assert not config.exists()
                    assert (external.read_bytes() if external.exists() else None) == external_before
                    appearance = ThemeProbe(
                        request, lambda: session, get, click, wait_for, capture, profile / "heed.db"
                    )
                    for value in ["light", "dark"]:
                        appearance.select(value)
                        click("#tools-button")
                        assert not get("#password-button", "displayed") and not get(
                            "#sync-button", "enabled"
                        )
                        capture("config-override-tools-" + value + ".png")
                        click("#tools-close")
                    capture("config-override-refused.png")
                if args.fetch_completeness:
                    wait_for(
                        lambda: executable_pids(app) and executable_pids(core), "packaged processes"
                    )
                    original_pids = (executable_pids(app), executable_pids(core))
                    assert all(len(pids) == 1 for pids in original_pids)
                    core_hash = hashlib.sha256(core.read_bytes()).hexdigest()
                    report = exercise_fetch_completeness(
                        fetch_server,
                        profile / "heed.db",
                        get,
                        click,
                        search,
                        wait_for,
                        row_count,
                        capture,
                    )
                    assert original_pids == (executable_pids(app), executable_pids(core))
                    assert hashlib.sha256(core.read_bytes()).hexdigest() == core_hash
                    report.update(
                        sha256=digest,
                        core_sha256=core_hash,
                        same_desktop_and_core_processes=True,
                        endpoint=fetch_evidence,
                    )
                elif args.local_imap_port:
                    if args.native_credentials:
                        assert "HEED_IMAP_PASSWORD" not in env
                        wait_for(
                            lambda: (
                                ("尚未配置邮箱" if args.initial_setup else "离线")
                                in get("#sync-state")
                            ),
                            "initial native credential state",
                        )
                        assert row_count() == 0

                        def database_rows(sql):
                            with sqlite3.connect(
                                f"{(profile / 'heed.db').as_uri()}?mode=ro", uri=True
                            ) as connection:
                                return connection.execute(sql).fetchall()

                        def save_password(password, observe, *, initial_setup=False):
                            nonlocal session
                            if not initial_setup:
                                click("#password-button")
                                wait_for(
                                    lambda: get("#password-dialog", "property/open"),
                                    "native password dialog",
                                )
                            target = element(
                                '#setup-form [name="password"]'
                                if initial_setup
                                else "#replacement-password"
                            )
                            if initial_setup:
                                click('#setup-form [name="password"]')
                                request(
                                    "POST",
                                    f"/session/{session}/execute/sync",
                                    {
                                        "script": "document.querySelector('#setup-submit').scrollIntoView({block:'end'})",
                                        "args": [],
                                    },
                                )
                                capture("initial-setup-submit.png")
                            request(
                                "POST",
                                f"/session/{session}/element/{target}/value",
                                {"text": password},
                            )
                            previous_pids = (executable_pids(app), executable_pids(core))
                            assert all(len(pids) == 1 for pids in previous_pids)
                            try:
                                if initial_setup:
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
                                else:
                                    click("#password-submit")
                            except RuntimeError:
                                pass  # Relaunch may close the old WebDriver connection.
                            wait_for(
                                lambda: (
                                    executable_pids(app)
                                    and executable_pids(core)
                                    and not (executable_pids(app) & previous_pids[0])
                                    and not (executable_pids(core) & previous_pids[1])
                                ),
                                "password save relaunch",
                            )
                            observe()  # Evidence from the actual relaunched instance, before stopping it.
                            process_evidence["credential_relaunch"] = inspect_core_profile(
                                app, core, profile, executable_pids
                            )
                            assert password not in config.read_text()
                            for pid in executable_pids(app):
                                os.kill(pid, signal.SIGTERM)
                            try:
                                request("DELETE", f"/session/{session}")
                            except RuntimeError:
                                pass
                            session = None
                            wait_for(
                                lambda: not executable_pids(app) and not executable_pids(core),
                                "credential test instance shutdown",
                            )
                            result = request(
                                "POST",
                                "/session",
                                {
                                    "capabilities": {
                                        "alwaysMatch": {"tauri:options": {"application": str(app)}}
                                    }
                                },
                            )
                            session = result["sessionId"]
                            request(
                                "POST",
                                f"/session/{session}/window/rect",
                                {"width": args.width, "height": args.height},
                            )

                        if args.initial_setup:
                            assert "HEED_IMAP_CONFIG" not in env and not config.exists()
                            wait_for(
                                lambda: get("#setup-pane", "displayed"), "first-run account form"
                            )
                            assert get("#workspace", "property/hidden")
                            expected_config = {
                                "account_id": "heed",
                                "host": "127.0.0.1",
                                "port": args.local_imap_port,
                                "username": "heed",
                                "mailbox": mailbox.name,
                                "transport": "local_plaintext",
                            }
                            click('#setup-form [name="transport"] option[value="start_tls"]')
                            assert get('#setup-form [name="port"]', "property/value") == "143"
                            click('#setup-form [name="transport"] option[value="implicit_tls"]')
                            assert get('#setup-form [name="port"]', "property/value") == "993"
                            assert get('#setup-form [name="account_id"]', "property/value") == ""
                            assert (
                                get('#setup-form [name="account_id"]', "attribute/aria-describedby")
                                == "account-name-help"
                            )
                            for name, value in expected_config.items():
                                if name == "account_id":
                                    continue  # Exercise the optional local-name default.
                                if name == "transport":
                                    click(
                                        '#setup-form [name="transport"] option[value="local_plaintext"]'
                                    )
                                else:
                                    target = element(f'#setup-form [name="{name}"]')
                                    request(
                                        "POST", f"/session/{session}/element/{target}/clear", {}
                                    )
                                    request(
                                        "POST",
                                        f"/session/{session}/element/{target}/value",
                                        {"text": str(value)},
                                    )
                            assert get('#setup-form [name="port"]', "property/value") == str(
                                args.local_imap_port
                            )
                            click('#setup-form [name="account_id"]')
                            request(
                                "POST",
                                f"/session/{session}/actions",
                                {
                                    "actions": [
                                        {
                                            "type": "key",
                                            "id": "keyboard",
                                            "actions": [
                                                {"type": "keyDown", "value": "\ue004"},
                                                {"type": "keyUp", "value": "\ue004"},
                                            ],
                                        }
                                    ]
                                },
                            )
                            assert (
                                request(
                                    "POST",
                                    f"/session/{session}/execute/sync",
                                    {"script": "return document.activeElement.name", "args": []},
                                )
                                == "host"
                            )
                            request(
                                "POST",
                                f"/session/{session}/actions",
                                {
                                    "actions": [
                                        {
                                            "type": "key",
                                            "id": "keyboard",
                                            "actions": [
                                                {"type": "keyDown", "value": "\ue008"},
                                                {"type": "keyDown", "value": "\ue004"},
                                                {"type": "keyUp", "value": "\ue004"},
                                                {"type": "keyUp", "value": "\ue008"},
                                            ],
                                        }
                                    ]
                                },
                            )
                            assert (
                                request(
                                    "POST",
                                    f"/session/{session}/execute/sync",
                                    {"script": "return document.activeElement.name", "args": []},
                                )
                                == "account_id"
                            )
                            capture(
                                "initial-setup-form.png"
                            )  # All settings, before entering password.
                        else:
                            click("#password-button")
                            wait_for(
                                lambda: get("#password-dialog", "property/open"),
                                "native password dialog",
                            )
                            capture("native-password-dialog.png")
                            click("#password-cancel")
                        save_password(
                            PASSWORD,
                            lambda: wait_for(
                                lambda: (
                                    database_rows(
                                        "SELECT count(*) FROM mailbox_entries WHERE active = 1 AND subject = 'Online GUI probe'"
                                    )
                                    == [(1,)]
                                ),
                                "actual relaunched core authenticates from native keyring",
                            ),
                            initial_setup=args.initial_setup,
                        )
                        if args.initial_setup:
                            assert json.loads(config.read_text()) == expected_config
                            assert config.stat().st_mode & 0o777 == 0o600
                            assert not (profile / "imap.json.tmp").exists()
                            wait_for(
                                lambda: get("#setup-pane", "property/hidden"),
                                "configured profile skips setup",
                            )
                    focused_pid, focused_windows = focus_owned_window()
                    shell_sync = exercise_sync_control(
                        request,
                        session,
                        get,
                        click,
                        element,
                        wait_for,
                        capture,
                        profile / "heed.db",
                    )
                    report = exercise_online(mailbox, get, click, wait_for, row_count, capture)
                    report["shell_sync_states"] = shell_sync
                    report["native_focused_window"] = {
                        "pid": focused_pid,
                        "window": focused_windows[0],
                    }
                    if args.initial_setup:
                        click("#export-close")
                        layout = request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {
                                "script": "const c=document.querySelector('#message-count');const original=c.textContent;c.textContent='100000+ 封';const r=c.getBoundingClientRect();const range=document.createRange();range.selectNodeContents(c);const lines=range.getClientRects().length;const label=document.querySelector('#mailbox-label').getBoundingClientRect();const result={lines,overlap:label.left<r.right&&label.right>r.left&&label.top<r.bottom&&label.bottom>r.top,overflow:document.documentElement.scrollWidth>innerWidth,label:label.toJSON(),count:r.toJSON()};c.textContent=original;return result",
                                "args": [],
                            },
                        )
                        assert (
                            layout["lines"] == 1
                            and not layout["overlap"]
                            and not layout["overflow"]
                        ), layout
                        capture("long-mailbox-reader.png")
                        report["setup_port_defaults_and_custom_preserved"] = True
                        report["local_name_defaults_to_username"] = True
                        report["long_mailbox_large_count_layout"] = layout
                    if args.native_credentials:
                        report.update(
                            {
                                "system_keyring_authentication": True,
                                "gui_missing_credential_recovery": not args.initial_setup,
                                "gui_initial_account_setup": args.initial_setup,
                                "actual_relaunch_synced": True,
                                "fresh_session_online_actions": True,
                            }
                        )
                    if args.wrong_password_recovery:
                        report.update(
                            exercise_wrong_password(
                                mailbox,
                                get,
                                click,
                                wait_for,
                                row_count,
                                capture,
                                save_password,
                                database_rows,
                                config,
                                search,
                                theme_probe,
                            )
                        )
                    if args.network_recovery:
                        original_pids = (executable_pids(app), executable_pids(core))
                        assert all(len(pids) == 1 for pids in original_pids)
                        report.update(
                            exercise_network_recovery(
                                mailbox, proxy, get, click, wait_for, row_count, capture
                            )
                        )
                        assert original_pids == (executable_pids(app), executable_pids(core))
                        report["same_desktop_and_core_processes"] = True
                    report["sha256"] = digest
                elif args.theme_setup:
                    focused_pid, focused_windows = focus_owned_window()
                    theme_probe.exercise(setup=True)
                    report = {
                        "sha256": digest,
                        "packaged_gui": True,
                        "real_account": False,
                        **theme_probe.report,
                    }
                    report["native_focused_window"] = {
                        "pid": focused_pid,
                        "window": focused_windows[0],
                    }
                elif args.zoom_audit:
                    app_pid, windows = focus_owned_window()
                    assert int(zoom_owner.read_text()) == app_pid

                    def recover_zoom(click_zoom, actions, js):
                        crash_targets = executable_pids(core)
                        original_app = executable_pids(app)
                        assert len(crash_targets) == len(original_app) == 1
                        before = actions.durable()
                        body = js("return document.querySelector('#reader-body').textContent")
                        os.kill(next(iter(crash_targets)), signal.SIGKILL)
                        wait_for(
                            lambda: get("#core-recovery", "displayed"), "narrow actual core loss"
                        )
                        assert (
                            js("return document.querySelector('#reader-body').textContent") == body
                        )
                        assert not get("#search-input", "enabled") and not get(
                            "#seen-button", "enabled"
                        )
                        # Native Tab reaches the recovery button and scrolls it into view.
                        for _ in range(8):
                            actions.key("\ue004")
                            if actions.active() == "core-restart":
                                break
                        geometry = actions.visible("#core-restart")
                        assert get("#core-restart", "enabled")
                        capture("narrow-core-loss.png")
                        try:
                            actions.key("\ue007")
                        except RuntimeError:
                            pass  # Relaunch closes this WebDriver connection.
                        wait_for(
                            lambda: (
                                executable_pids(app)
                                and not executable_pids(app) & original_app
                                and executable_pids(core)
                            ),
                            "narrow actual relaunch",
                        )
                        wait_for(
                            lambda: inspect_core_profile(app, core, profile, executable_pids),
                            "narrow relaunched core database",
                        )
                        observed = inspect_core_profile(app, core, profile, executable_pids)
                        assert before == actions.durable()
                        assert int(zoom_owner.read_text()) == app_pid
                        for pid in executable_pids(app):
                            os.kill(pid, signal.SIGTERM)
                        wait_for(
                            lambda: not executable_pids(app) and not executable_pids(core),
                            "narrow relaunched process shutdown",
                        )
                        return {
                            "nativeZoom": 2,
                            "gtkScale": args.gtk_scale,
                            "window": {"width": 720, "height": 500},
                            "button": geometry,
                            "cachedBodyPreserved": True,
                            "durableStatePreserved": True,
                            "actualRelaunch": observed,
                            "originalProbeOwnerUnchanged": True,
                        }

                    report = exercise_zoom(
                        request,
                        session,
                        get,
                        click,
                        element,
                        wait_for,
                        capture,
                        profile / "heed.db",
                        zoom_control,
                        zoom_report,
                        app_pid,
                        windows[0],
                        args.zoom_audit,
                        args.zoom_widths,
                        artifacts,
                        zoom_run,
                        args.gtk_scale,
                        recover_zoom,
                    )
                    report.update(
                        sha256=digest,
                        packaged_gui=True,
                        native_focused_window={"pid": app_pid, "window": windows[0]},
                    )
                elif args.mail_list:
                    app_pid, windows = focus_owned_window()
                    shell_report = exercise_shell(
                        request,
                        session,
                        get,
                        click,
                        element,
                        wait_for,
                        capture,
                        profile / "heed.db",
                    )
                    report = exercise_mail_list(
                        request,
                        session,
                        get,
                        click,
                        element,
                        wait_for,
                        capture,
                        profile / "heed.db",
                    )
                    report["shell"] = shell_report
                    report["reader"] = exercise_reader(
                        request,
                        session,
                        get,
                        click,
                        element,
                        wait_for,
                        capture,
                        profile / "heed.db",
                        app_pid,
                    )
                    if args.visual_comparison:
                        report["visual"] = exercise_visual(
                            request,
                            session,
                            get,
                            click,
                            element,
                            wait_for,
                            capture,
                            profile / "heed.db",
                            args.visual_comparison,
                        )
                    report.update(
                        sha256=digest,
                        packaged_gui=True,
                        native_focused_window={"pid": app_pid, "window": windows[0]},
                    )
                    # Real core loss with a full first page: retain a complete row
                    # and reachable recovery/search/pagination at minimum size.
                    body_before = get("#reader-body")
                    crash_targets = executable_pids(core)
                    assert len(crash_targets) == 1, crash_targets
                    os.kill(next(iter(crash_targets)), signal.SIGKILL)
                    wait_for(lambda: get("#core-recovery", "displayed"), "full-list core recovery")
                    assert get("#reader-body") == body_before
                    assert not get("#search-input", "enabled") and not get(
                        "#more-button", "enabled"
                    )
                    assert get("#core-restart", "enabled")
                    geometry = request(
                        "POST",
                        f"/session/{session}/execute/sync",
                        {
                            "script": """
                      const list=document.querySelector('#message-list'); list.scrollTop=0;
                      return {shell:document.querySelector('#app-shell-root').getBoundingClientRect().toJSON(),list:list.getBoundingClientRect().toJSON(),row:list.firstElementChild.getBoundingClientRect().toJSON(),
                        controls:['#search-input','#more-button','#core-restart'].map(s=>({id:s,rect:document.querySelector(s).getBoundingClientRect().toJSON()})),
                        width:innerWidth,height:innerHeight,scrollWidth:document.documentElement.scrollWidth};""",
                            "args": [],
                        },
                    )
                    assert (
                        geometry["row"]["top"] >= geometry["list"]["top"]
                        and geometry["row"]["bottom"] <= geometry["list"]["bottom"]
                    ), geometry
                    assert geometry["scrollWidth"] == geometry["width"], geometry
                    assert all(
                        0 <= item["rect"]["top"] < item["rect"]["bottom"] <= geometry["height"]
                        for item in geometry["controls"]
                    ), geometry
                    report["full_list_core_loss"] = geometry
                    capture("mail-list-core-loss.png")
                elif args.keyboard:
                    report = exercise_keyboard(
                        request, session, get, click, element, wait_for, capture
                    )
                    report.update(sha256=digest, packaged_gui=True)
                else:
                    wait_for(lambda: "Packaged GUI probe" in get("#message-list"), "cached list")
                    wait_for(lambda: "离线" in get("#sync-state"), "offline status")
                    wait_for(lambda: row_count() == 2, "two cached rows")
                    if theme_probe:
                        theme_probe.exercise()
                    if history_probe:
                        history_probe.exercise()
                    layout = request(
                        "POST",
                        f"/session/{session}/execute/sync",
                        {
                            "script": "return {width:innerWidth,height:innerHeight,scrollWidth:document.documentElement.scrollWidth,scrollHeight:document.documentElement.scrollHeight,headerHeight:document.querySelector('.topbar').getBoundingClientRect().height,workspaceBottom:document.querySelector('#workspace').getBoundingClientRect().bottom}",
                            "args": [],
                        },
                    )
                    search("WebView")  # Appears only in the target's cached body.
                    wait_for(
                        lambda: row_count() == 1 and "Packaged GUI probe" in get("#message-list"),
                        "body-only match",
                    )
                    assert "Unrelated message" not in get("#message-list")
                    search("NoMatchingProbeToken")
                    wait_for(
                        lambda: row_count() == 0 and "没有找到匹配" in get("#list-message"),
                        "empty search",
                    )
                    search("")
                    wait_for(lambda: row_count() == 2, "clear search restores list")
                    search("WebView")
                    wait_for(lambda: row_count() == 1, "repeat body search")
                    time.sleep(0.3)
                    (artifacts / "search.png").write_bytes(
                        base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                    )
                    click(".message-row")
                    wait_for(lambda: "Offline WebView body" in get("#reader-body"), "cached reader")
                    wait_for(lambda: get("#seen-button", "enabled"), "Seen action ready")
                    click("#seen-button")
                    wait_for(
                        lambda: "已在本地保存" in get("#operation-state"), "offline Seen saved"
                    )
                    assert not get("#seen-button", "enabled")
                    time.sleep(0.3)  # Allow a paint before capturing the native WebView.
                    (artifacts / "reader.png").write_bytes(
                        base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                    )
                    if args.credential_store_unavailable:
                        before_pids = (executable_pids(app), executable_pids(core))
                        before_config = config.read_bytes()
                        assert all(len(pids) == 1 for pids in before_pids)
                        click("#password-button")
                        wait_for(
                            lambda: get("#password-dialog", "property/open"),
                            "unavailable credential dialog",
                        )
                        for _ in range(2):
                            target = element("#replacement-password")
                            request(
                                "POST",
                                f"/session/{session}/element/{target}/value",
                                {"text": "synthetic-unsaved-password"},
                            )
                            click("#password-submit")
                            wait_for(
                                lambda: (
                                    "无法保存密码" in get("#password-message")
                                    and get("#password-submit", "enabled")
                                ),
                                "native credential failure permits retry",
                            )
                            assert "credential manager could not save the password" in get(
                                "#password-message"
                            )
                            assert get("#replacement-password", "property/value") == ""
                            assert get("#password-cancel", "enabled")
                            assert before_pids == (executable_pids(app), executable_pids(core))
                        time.sleep(0.3)
                        (artifacts / "credential-save-failed.png").write_bytes(
                            base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                        )
                        click("#password-cancel")
                        wait_for(
                            lambda: not get("#password-dialog", "property/open"),
                            "cancel after native save failure",
                        )
                        assert config.read_bytes() == before_config
                        assert get("#core-recovery", "property/hidden")
                        assert "Offline WebView body" in get("#reader-body")
                        assert "已在本地保存" in get("#operation-state")
                        # Also verify cancelling an unsubmitted replacement clears it.
                        click("#password-button")
                        target = element("#replacement-password")
                        request(
                            "POST",
                            f"/session/{session}/element/{target}/value",
                            {"text": "synthetic-cancelled-password"},
                        )
                        click("#password-cancel")
                        click("#password-button")
                        assert get("#replacement-password", "property/value") == ""
                        click("#password-cancel")
                    click("#export-button")
                    initial_focus = request(
                        "POST",
                        f"/session/{session}/execute/sync",
                        {"script": "return document.activeElement.id", "args": []},
                    )
                    assert initial_focus == "export-close", (
                        "maintenance must start on a neutral action"
                    )

                    key = key_actions(request, session)

                    key("\ue00c")  # Escape closes the native dialog.
                    wait_for(
                        lambda: not get("#export-dialog", "property/open"),
                        "Escape closes maintenance",
                    )
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {"script": "return document.activeElement.id", "args": []},
                        )
                        == "tools-button"
                    )
                    key("\ue007")  # Enter activates the restored trigger focus.
                    wait_for(lambda: get("#tools-dialog", "property/open"), "Enter reopens tools")
                    click("#export-button")
                    wait_for(
                        lambda: get("#export-dialog", "property/open"), "Enter reopens maintenance"
                    )
                    key("\ue004")  # Tab moves from close to the first task heading.
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {"script": "return document.activeElement.tagName", "args": []},
                        )
                        == "SUMMARY"
                    )
                    request(
                        "POST",
                        f"/session/{session}/actions",
                        {
                            "actions": [
                                {
                                    "type": "key",
                                    "id": "keyboard",
                                    "actions": [
                                        {"type": "keyDown", "value": "\ue008"},
                                        {"type": "keyDown", "value": "\ue004"},
                                        {"type": "keyUp", "value": "\ue004"},
                                        {"type": "keyUp", "value": "\ue008"},
                                    ],
                                }
                            ]
                        },
                    )
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {"script": "return document.activeElement.id", "args": []},
                        )
                        == "export-close"
                    )
                    time.sleep(0.3)
                    (artifacts / "maintenance-overview.png").write_bytes(
                        base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                    )
                    wait_for(
                        lambda: get("#backup-start", "enabled"), "maintenance capability handshake"
                    )
                    click("#backup-start")
                    wait_for(lambda: "备份完成" in get("#backup-message"), "GUI backup")
                    backup = Path(get("#backup-path", "property/value"))
                    assert backup.parent == profile / "backups" and backup.is_file()
                    with sqlite3.connect(f"{backup.as_uri()}?mode=ro", uri=True) as connection:
                        assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
                        assert connection.execute(
                            "SELECT desired_state, status FROM operation_outbox"
                        ).fetchall() == [("seen", "pending")]
                        original_operations = connection.execute(
                            "SELECT * FROM operation_outbox ORDER BY id"
                        ).fetchall()
                    click("#export-start")
                    wait_for(lambda: "已导出" in get("#export-message"), "GUI event export")
                    exported = Path(get("#export-path", "property/value"))
                    assert exported.parent == profile / "exports"
                    events = [json.loads(line) for line in exported.read_text().splitlines()]
                    assert any(event["kind"] == "opened" for event in events)
                    assert all(
                        set(event)
                        == {"format_version", "sequence", "occurred_at", "entry_id", "kind"}
                        for event in events
                    )
                    click("#retention-section summary")
                    retention_report = {}
                    if args.event_retention:
                        events, removed_events, retention_report = exercise_retention(
                            retention_seed,
                            events,
                            exported,
                            backup,
                            get,
                            click,
                            wait_for,
                            set_value,
                            key,
                            capture,
                        )
                    click("#retention-preview")
                    wait_for(lambda: "预览：0" in get("#retention-message"), "retention preview")
                    assert not get("#retention-apply", "enabled")
                    screenshot = request("GET", f"/session/{session}/screenshot")
                    (artifacts / "maintenance.png").write_bytes(base64.b64decode(screenshot))
                    old_desktop = executable_pids(app)
                    old_core = executable_pids(core)
                    assert old_desktop and old_core, "packaged processes must be running"
                    request("DELETE", f"/session/{session}/window")
                    try:
                        request("DELETE", f"/session/{session}")
                    except RuntimeError:
                        pass  # Last-window close may have already ended the session.
                    session = None
                    wait_for(
                        lambda: not executable_pids(app) and not executable_pids(core),
                        "desktop/core exit and profile release",
                    )
                    result = request(
                        "POST",
                        "/session",
                        {
                            "capabilities": {
                                "alwaysMatch": {"tauri:options": {"application": str(app)}}
                            }
                        },
                    )
                    session = result["sessionId"]
                    request(
                        "POST",
                        f"/session/{session}/window/rect",
                        {"width": args.width, "height": args.height},
                    )
                    wait_for(
                        lambda: row_count() == 2 and "离线" in get("#sync-state"),
                        "reopened offline profile",
                    )
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {
                                "script": "return localStorage.getItem('heed-profile-probe');",
                                "args": [],
                            },
                        )
                        == profile_marker
                    )
                    if theme_probe:
                        theme_probe.reopened()
                    if history_probe:
                        history_probe.reopened()
                    assert not (executable_pids(app) & old_desktop)
                    assert not (executable_pids(core) & old_core)
                    search("WebView")
                    wait_for(lambda: row_count() == 1, "search after restart")
                    click(".message-row")
                    wait_for(
                        lambda: (
                            "Offline WebView body" in get("#reader-body")
                            and "已在本地保存" in get("#operation-state")
                        ),
                        "cached read and pending Seen after restart",
                    )
                    assert not get("#seen-button", "enabled")
                    time.sleep(0.3)
                    (artifacts / "reopened.png").write_bytes(
                        base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                    )
                    click("#export-button")
                    click("#backup-start")
                    wait_for(lambda: "备份完成" in get("#backup-message"), "backup after restart")
                    reopened_backup = Path(get("#backup-path", "property/value"))
                    assert reopened_backup != backup
                    with sqlite3.connect(
                        f"{reopened_backup.as_uri()}?mode=ro", uri=True
                    ) as connection:
                        assert (
                            connection.execute(
                                "SELECT * FROM operation_outbox ORDER BY id"
                            ).fetchall()
                            == original_operations
                        )
                    click("#export-start")
                    wait_for(lambda: "已导出" in get("#export-message"), "events after restart")
                    reopened_events = [
                        json.loads(line)
                        for line in Path(get("#export-path", "property/value"))
                        .read_text()
                        .splitlines()
                    ]
                    assert all(event in reopened_events for event in events), (
                        "original event identities must survive"
                    )
                    if args.event_retention:
                        verify_retention_persisted(reopened_backup, reopened_events, removed_events)
                    click("#export-close")
                    crash_targets = executable_pids(core)
                    desktop_before_crash = executable_pids(app)
                    assert len(crash_targets) == 1, "only the isolated packaged core may be killed"
                    os.kill(next(iter(crash_targets)), signal.SIGKILL)
                    wait_for(
                        lambda: "核心连接中断" in get("#sync-state"), "GUI detects terminated core"
                    )
                    wait_for(lambda: get("#core-recovery", "displayed"), "stable recovery notice")
                    if theme_probe:
                        theme_probe.recovery()
                    if history_probe:
                        history_probe.disconnected()
                    assert get("#core-restart", "enabled")
                    assert not get("#search-input", "enabled")
                    assert not get("#seen-button", "enabled")
                    assert not get("#banner", "displayed")
                    click("#export-button")
                    assert not get("#backup-start", "enabled") and not get(
                        "#export-start", "enabled"
                    )
                    click("#export-close")
                    assert executable_pids(app) == desktop_before_crash, (
                        "desktop must survive core exit"
                    )
                    assert not executable_pids(core), "core must not be automatically restarted"
                    assert "Offline WebView body" in get("#reader-body")
                    time.sleep(0.3)
                    (artifacts / "core-exited.png").write_bytes(
                        base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                    )
                    try:
                        click("#core-restart")
                    except RuntimeError:
                        pass  # Relaunch can close the old WebDriver session before click returns.
                    wait_for(
                        lambda: (
                            executable_pids(app)
                            and not (executable_pids(app) & desktop_before_crash)
                            and executable_pids(core)
                        ),
                        "recovery button launches new desktop and core",
                    )
                    wait_for(
                        lambda: inspect_core_profile(app, core, profile, executable_pids),
                        "actual relaunched core database",
                    )
                    process_evidence["core_relaunch"] = inspect_core_profile(
                        app, core, profile, executable_pids
                    )
                    # WebKit cannot attach this session to the relaunched process. End that
                    # isolated instance and create a new automated session to inspect state.
                    for pid in executable_pids(app):
                        os.kill(pid, signal.SIGTERM)
                    try:
                        request("DELETE", f"/session/{session}")
                    except RuntimeError:
                        pass
                    session = None
                    wait_for(
                        lambda: not executable_pids(app) and not executable_pids(core),
                        "relaunched test instance shutdown",
                    )
                    result = request(
                        "POST",
                        "/session",
                        {
                            "capabilities": {
                                "alwaysMatch": {"tauri:options": {"application": str(app)}}
                            }
                        },
                    )
                    session = result["sessionId"]
                    request(
                        "POST",
                        f"/session/{session}/window/rect",
                        {"width": args.width, "height": args.height},
                    )
                    wait_for(
                        lambda: row_count() == 2 and "离线" in get("#sync-state"),
                        "recovery after core failure",
                    )
                    search("WebView")
                    wait_for(lambda: row_count() == 1, "recovered search")
                    click(".message-row")
                    wait_for(
                        lambda: (
                            "已在本地保存" in get("#operation-state")
                            and "Offline WebView body" in get("#reader-body")
                        ),
                        "recovered cached body and pending operation",
                    )
                    assert not get("#seen-button", "enabled")
                    click("#export-button")
                    click("#backup-start")
                    wait_for(lambda: "备份完成" in get("#backup-message"), "post-failure backup")
                    recovered_backup = Path(get("#backup-path", "property/value"))
                    with sqlite3.connect(
                        f"{recovered_backup.as_uri()}?mode=ro", uri=True
                    ) as connection:
                        assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
                        assert (
                            connection.execute(
                                "SELECT * FROM operation_outbox ORDER BY id"
                            ).fetchall()
                            == original_operations
                        )
                    click("#export-start")
                    wait_for(lambda: "已导出" in get("#export-message"), "post-failure events")
                    recovered_events = [
                        json.loads(line)
                        for line in Path(get("#export-path", "property/value"))
                        .read_text()
                        .splitlines()
                    ]
                    assert all(event in recovered_events for event in reopened_events)
                    if args.event_retention:
                        verify_retention_persisted(
                            recovered_backup, recovered_events, removed_events
                        )
                        retention_report["retention_survives_reopen_and_core_recovery"] = True
                    report = {
                        "sha256": digest,
                        "packaged_gui": True,
                        "offline_list_read_seen": True,
                        "backup_integrity": True,
                        "export_opened": True,
                        "retention_preview": True,
                        "body_search": True,
                        "empty_search": True,
                        "clear_search": True,
                        "window_close_reopen": True,
                        "same_pending_operation": True,
                        "events_preserved": True,
                        "core_exit_detected": True,
                        "core_exit_recovered": True,
                        "restart_button_spawned": True,
                        "real_account": False,
                        "layout": layout,
                        "maintenance_initial_focus": initial_focus,
                        "dialog_escape_enter": True,
                        "native_credential_save_failure": args.credential_store_unavailable,
                        "credential_failure_no_restart_secret_cleared": args.credential_store_unavailable,
                    }
                    report.update(retention_report)
                    if theme_probe:
                        report.update(theme_probe.report)
                    if history_probe:
                        history_probe.reopened()
                        report.update(history_probe.report)
                if (
                    args.explicit_profile
                    and not args.initial_setup
                    and not args.config_override_error
                ):

                    def reopen_driver(next_env):
                        nonlocal driver, session
                        request("DELETE", f"/session/{session}")
                        wait_for(
                            lambda: not executable_pids(app) and not executable_pids(core),
                            "profile switch shutdown",
                        )
                        os.killpg(driver.pid, signal.SIGTERM)
                        driver.wait(timeout=10)
                        wait_for(
                            lambda: (
                                not any(
                                    line.split()[4] == str(root / "runtime/doc")
                                    for line in Path("/proc/self/mountinfo")
                                    .read_text()
                                    .splitlines()
                                )
                            ),
                            "profile switch portal exit",
                        )
                        session = None
                        driver = subprocess.Popen(
                            ["xvfb-run", "-a", *bus_command, "--", *driver_command],
                            env=next_env,
                            stdout=log,
                            stderr=subprocess.STDOUT,
                            start_new_session=True,
                            umask=0o022,
                        )
                        wait_for(lambda: request("GET", "/status"), "profile switch driver")
                        result = request(
                            "POST",
                            "/session",
                            {
                                "capabilities": {
                                    "alwaysMatch": {"tauri:options": {"application": str(app)}}
                                }
                            },
                        )
                        session = result["sessionId"]
                        return driver, session

                    sibling = root / "sibling profile"
                    sibling.mkdir(mode=0o700)
                    (sibling / "imap.json").write_bytes(config.read_bytes())
                    sibling_env = {**env, "HEED_PROFILE_DIR": str(sibling)}
                    driver, session = reopen_driver(sibling_env)
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {
                                "script": "return localStorage.getItem('heed-profile-probe');",
                                "args": [],
                            },
                        )
                        is None
                    )
                    request(
                        "POST",
                        f"/session/{session}/execute/sync",
                        {
                            "script": "localStorage.setItem('heed-profile-probe','sibling-profile');",
                            "args": [],
                        },
                    )
                    driver, session = reopen_driver(sibling_env)
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {
                                "script": "return localStorage.getItem('heed-profile-probe');",
                                "args": [],
                            },
                        )
                        == "sibling-profile"
                    )
                    driver, session = reopen_driver(env)
                    assert (
                        request(
                            "POST",
                            f"/session/{session}/execute/sync",
                            {
                                "script": "return localStorage.getItem('heed-profile-probe');",
                                "args": [],
                            },
                        )
                        == profile_marker
                    )
                    report["two_profile_webview_markers_isolated"] = True
            except Exception as error:
                if args.zoom_audit:
                    (artifacts / "failure.json").write_text(
                        json.dumps(
                            {"passed": False, "error": str(error), "partial": "partial.json"},
                            indent=2,
                        )
                        + "\n"
                    )
                if session:
                    try:
                        (artifacts / "failure.html").write_text(
                            request("GET", f"/session/{session}/source")
                        )
                        (artifacts / "failure.png").write_bytes(
                            base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                        )
                        print(request("GET", f"/session/{session}/url"), flush=True)
                    except Exception:
                        pass
                raise
            finally:
                if session:
                    try:
                        request("DELETE", f"/session/{session}")
                    except RuntimeError, urllib.error.URLError:
                        pass
                try:
                    os.killpg(driver.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    driver.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(driver.pid, signal.SIGKILL)
                    driver.wait()
                # The private portal may need a moment to release its FUSE mount
                # after D-Bus exits, even though the driver process has finished.
                # ismount can report false for a disconnected FUSE endpoint just before
                # the kernel removes the mount; use mountinfo before recursive cleanup.
                wait_for(
                    lambda: (
                        not any(
                            line.split()[4] == str(root / "runtime/doc")
                            for line in Path("/proc/self/mountinfo").read_text().splitlines()
                        )
                    ),
                    "private portal unmount",
                )
                if args.fetch_completeness or args.zoom_audit:
                    wait_for(
                        lambda: not executable_pids(app) and not executable_pids(core),
                        "owned GUI cleanup",
                    )
                    if args.zoom_audit:
                        (artifacts / "cleanup.json").write_text(
                            json.dumps({"owned_processes_stopped": True}) + "\n"
                        )
        if args.explicit_profile:
            assert snapshot(default_profile) == default_before
            assert any(p.is_file() for p in (profile / "webview").rglob("*")), (
                "explicit WebView storage missing"
            )
            report.update(
                explicit_profile=True,
                default_profile_unchanged=True,
                webview_under_selected_profile=True,
                config_override_used=bool(args.config_override_error),
                invalid_profile_rejected_before_start=not args.initial_setup,
                webview_storage_survives_reopen=not args.initial_setup,
                new_profile_private=args.initial_setup,
            )
        report["actual_process_observations"] = process_evidence
        report["config_override_error"] = args.config_override_error
    if args.zoom_audit:
        assert not root.exists()
        assert hashlib.sha256(package.read_bytes()).hexdigest() == digest
        report["temporary_resources_cleaned"] = True
    if args.fetch_completeness:
        assert not root.exists() and fetch_evidence["endpoint_stopped"]
        assert hashlib.sha256(package.read_bytes()).hexdigest() == digest
        report["temporary_resources_cleaned"] = True
    (artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    if args.zoom_audit == "after" and not report["passed"]:
        raise AssertionError(f"zoom audit: {len(report['violations'])} violations; see report.json")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
