#!/usr/bin/env python3
"""Launch an isolated Xvfb, Vite and WebKit preview; retain failures and clean owned groups."""

import argparse
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def run(artifacts, scenario="preview"):
    artifacts.mkdir(parents=True, exist_ok=False)
    repo = Path(__file__).resolve().parent.parent
    report = {"passed": False, "commands": [], "cleanup": []}
    children = []
    logs = []
    try:
        with tempfile.TemporaryDirectory(prefix="heed-component-preview-") as scratch:
            env = {k: v for k, v in os.environ.items() if not k.startswith("HEED_")}
            for key, name in [
                ("XDG_DATA_HOME", "data"),
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_CACHE_HOME", "cache"),
                ("XDG_RUNTIME_DIR", "runtime"),
            ]:
                p = Path(scratch) / name
                p.mkdir(mode=0o700)
                env[key] = str(p)
            # WSL/Xvfb rendering diagnostics only; no WebView security relaxation.
            env["WEBKIT_DISABLE_DMABUF_RENDERER"] = "1"
            web_port, driver_port = port(), port()
            commands = [
                (
                    ["npm", "run", "dev", "--", "--port", str(web_port)],
                    repo / "desktop",
                    "vite.log",
                ),
                (["WebKitWebDriver", f"--port={driver_port}"], repo, "webkit.log"),
            ]
            try:
                for command, cwd, name in commands:
                    log = (artifacts / name).open("w")
                    logs.append(log)
                    child = subprocess.Popen(
                        command,
                        cwd=cwd,
                        env=env,
                        stdout=log,
                        stderr=subprocess.STDOUT,
                        start_new_session=True,
                    )
                    children.append(child)
                    report["commands"].append({"argv": command, "cwd": str(cwd), "pid": child.pid})
                for url in [
                    f"http://127.0.0.1:{web_port}/preview/",
                    f"http://127.0.0.1:{driver_port}/status",
                ]:
                    deadline = time.monotonic() + 20
                    while True:
                        if any(c.poll() is not None for c in children):
                            raise RuntimeError("preview service exited before readiness")
                        try:
                            with urllib.request.urlopen(url, timeout=1) as response:
                                assert response.status == 200
                            break
                        except OSError, AssertionError:
                            if time.monotonic() > deadline:
                                raise
                            time.sleep(0.1)
                test_script = {
                    "preview": "test-component-preview.py",
                    "list-dom": "test-list-dom.py",
                    "workspace-preview": "test-workspace-preview.py",
                }[scenario]
                command = [
                    sys.executable,
                    str(repo / "scripts" / test_script),
                    "--driver",
                    f"http://127.0.0.1:{driver_port}",
                    "--origin",
                    f"http://127.0.0.1:{web_port}",
                    "--driver-pid",
                    str(children[1].pid),
                    "--artifacts",
                    str(artifacts / "preview"),
                ]
                with (artifacts / "test.log").open("w") as log:
                    result = subprocess.run(
                        command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=180
                    )
                report["test"] = {"argv": command, "exit_code": result.returncode}
                report["passed"] = result.returncode == 0
            finally:
                for child in reversed(children):
                    try:
                        os.killpg(child.pid, signal.SIGTERM)
                        child.wait(timeout=10)
                        report["cleanup"].append({"pid": child.pid, "stopped": True})
                    except ProcessLookupError:
                        report["cleanup"].append({"pid": child.pid, "stopped": True})
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                        child.wait(timeout=10)
                        report["cleanup"].append({"pid": child.pid, "forced": True})
                        report["passed"] = False
    except Exception as error:
        report["error"] = str(error)
        report["passed"] = False
    finally:
        for log in logs:
            log.close()
        (artifacts / "execution.json").write_text(json.dumps(report, indent=2) + "\n")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inside", action="store_true")
    parser.add_argument(
        "--scenario", choices=["preview", "list-dom", "workspace-preview"], default="preview"
    )
    parser.add_argument("artifacts", type=Path)
    args = parser.parse_args()
    if args.inside:
        raise SystemExit(run(args.artifacts.resolve(), args.scenario))
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in ["DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"]
        and not k.startswith("HEED_")
    }
    raise SystemExit(
        subprocess.call(
            [
                "xvfb-run",
                "-a",
                "dbus-run-session",
                "--",
                sys.executable,
                __file__,
                "--inside",
                "--scenario",
                args.scenario,
                str(args.artifacts.resolve()),
            ],
            env=env,
        )
    )
