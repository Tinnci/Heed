#!/usr/bin/env python3
"""Exercise the isolated component preview with an already running WebKitWebDriver."""

import argparse
import base64
import json
import os
import subprocess
import time
import urllib.request
from pathlib import Path

from component_contrast import contrast, exercise_states, key


def run(driver, origin, artifacts, driver_pid):
    artifacts.mkdir(parents=True, exist_ok=False)
    session = None
    report = {
        "passed": False,
        "scope": "MiniBrowser component preview; no packaged application or RPC",
        "checks": [],
    }

    def request(method, route, value=None):
        data = None if value is None else json.dumps(value).encode()
        req = urllib.request.Request(
            driver + route, data=data, method=method, headers={"Content-Type": "application/json"}
        )
        with urllib.request.urlopen(req, timeout=35) as response:
            result = json.load(response)["value"]
        if isinstance(result, dict) and result.get("error"):
            raise RuntimeError(result)
        return result

    def execute(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    def element(selector):
        result = request(
            "POST", f"/session/{session}/element", {"using": "css selector", "value": selector}
        )
        return next(iter(result.values()))

    def click(selector):
        request("POST", f"/session/{session}/element/{element(selector)}/click", {})

    def keys(selector, text):
        request("POST", f"/session/{session}/element/{element(selector)}/value", {"text": text})

    def until(script):
        for _ in range(100):
            if execute(script):
                return
            time.sleep(0.1)
        raise AssertionError(script)

    try:
        session = request(
            "POST", "/session", {"capabilities": {"alwaysMatch": {"browserName": "MiniBrowser"}}}
        )["sessionId"]
        request("POST", f"/session/{session}/url", {"url": origin + "/preview/"})
        until("return !!document.querySelector('#preview-query')")
        # A driver-owned MiniBrowser on this isolated X server must have real X11
        # focus. activeElement alone cannot establish document.hasFocus().
        window_ids = (
            subprocess.check_output(
                ["xdotool", "search", "--onlyvisible", "--class", "MiniBrowser"], timeout=10
            )
            .decode()
            .split()
        )
        owned = []
        for window_id in window_ids:
            pid = int(subprocess.check_output(["xdotool", "getwindowpid", window_id], timeout=10))
            if os.getpgid(pid) == os.getpgid(driver_pid):
                owned.append((window_id, pid))
        assert len(owned) == 1, owned
        subprocess.run(["xdotool", "windowfocus", "--sync", owned[0][0]], check=True, timeout=10)
        until("return document.hasFocus()")
        until("return document.fonts.status === 'loaded'")
        report["font_resources"] = execute(
            "return performance.getEntriesByType('resource').filter(e=>/woff/.test(e.name)).map(e=>({url:e.name,bytes:e.decodedBodySize}))"
        )
        assert report["font_resources"] == [], (
            "default preview must use the same local fallback contract as production"
        )
        report["font_contract"] = execute(
            "return getComputedStyle(document.documentElement).fontFamily"
        )
        assert all(
            name in report["font_contract"]
            for name in [
                "Geist Variable",
                "PingFang SC",
                "Microsoft YaHei UI",
                "Noto Sans CJK SC",
                "system-ui",
                "sans-serif",
            ]
        )
        report["native_focus"] = {
            "window": owned[0][0],
            "pid": owned[0][1],
            "driver_pid": driver_pid,
        }

        for width, height in [(720, 500), (900, 760)]:
            request("POST", f"/session/{session}/window/rect", {"width": width, "height": height})
            for theme in ["light", "dark"]:
                if execute("return document.documentElement.dataset.theme || 'light'") != theme:
                    click("#preview-theme")
                until(
                    "return getComputedStyle(document.body).backgroundColor === "
                    + json.dumps("rgb(255, 255, 255)" if theme == "light" else "rgb(25, 34, 29)")
                )
                until("return document.hasFocus()")
                metrics = execute(
                    "return {width:innerWidth,height:innerHeight,scrollWidth:document.documentElement.scrollWidth,theme:document.documentElement.dataset.theme||'light',focused:document.hasFocus()}"
                )
                metrics["outer"] = request("GET", f"/session/{session}/window/rect")
                assert metrics["scrollWidth"] == metrics["width"], metrics
                pairs = exercise_states(request, session, execute, element)
                click("#preview-query")
                keys("#preview-query", "\ue00c")  # Escape clears prior query.
                keys("#preview-query", "合成邮件")
                previous = int(
                    execute("return document.querySelector('#preview-result').dataset.submissions")
                )
                keys("#preview-query", "\ue007")  # Enter: actual form submission.
                until("return document.querySelector('#preview-result').textContent === '合成邮件'")
                assert (
                    int(
                        execute(
                            "return document.querySelector('#preview-result').dataset.submissions"
                        )
                    )
                    == previous + 1
                )
                keys("#preview-query", "\ue00c")
                assert execute("return document.querySelector('#preview-query').value") == ""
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
                assert execute("return document.activeElement.id") == "preview-submit"
                key(request, session, "\ue004", shift=True)
                assert execute("return document.activeElement.id") == "preview-query"
                focus_pair = contrast(execute, "#preview-query", focus=True)
                click("#button-link")
                key(request, session, "\ue004")
                assert execute("return document.activeElement.id") == "preview-after-disabled"
                click("#preview-query")
                key(request, session, "\ue004")
                focus = execute("return getComputedStyle(document.activeElement).outlineStyle")
                assert focus == "solid", focus
                time.sleep(0.3)  # Let the native paint catch up before collecting visual evidence.
                png = request("GET", f"/session/{session}/screenshot")
                (artifacts / f"{width}-{theme}.png").write_bytes(base64.b64decode(png))
                report["checks"].append(
                    {
                        "metrics": metrics,
                        "contrast": pairs,
                        "enter_escape_tab": True,
                        "focus_outline": focus,
                        "focus_contrast": focus_pair,
                        "disabled_skipped": True,
                    }
                )
        report["passed"] = True
    except Exception as error:
        report["error"] = str(error)
        if session:
            try:
                (artifacts / "failure.png").write_bytes(
                    base64.b64decode(request("GET", f"/session/{session}/screenshot"))
                )
            except Exception as capture_error:
                report["capture_error"] = str(capture_error)
        raise
    finally:
        if session:
            try:
                request("DELETE", f"/session/{session}")
                report["session_closed"] = True
            except Exception as error:
                report["passed"] = False
                report["cleanup_error"] = str(error)
        (artifacts / "report.json").write_text(
            json.dumps(report, ensure_ascii=False, indent=2) + "\n"
        )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", default="http://127.0.0.1:17561")
    parser.add_argument("--origin", default="http://127.0.0.1:1427")
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument(
        "--driver-pid",
        type=int,
        required=True,
        help="owned WebKitWebDriver process group for native focus validation",
    )
    args = parser.parse_args()
    raise SystemExit(run(args.driver, args.origin, args.artifacts, args.driver_pid))
