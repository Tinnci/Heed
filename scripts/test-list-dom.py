#!/usr/bin/env python3
"""Run production page wiring with deterministic test-only native RPC responses."""

import argparse
import base64
import json
import os
import subprocess
import time
import urllib.request
from pathlib import Path


def run(driver, origin, artifacts, driver_pid):
    artifacts.mkdir(parents=True, exist_ok=False)
    session = None
    report = {"passed": False}

    def request(method, route, value=None):
        req = urllib.request.Request(
            driver + route,
            data=None if value is None else json.dumps(value).encode(),
            method=method,
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=130) as response:
            result = json.load(response)["value"]
        if isinstance(result, dict) and result.get("error") and "message" in result:
            raise RuntimeError(result)
        return result

    def js(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    try:
        session = request(
            "POST", "/session", {"capabilities": {"alwaysMatch": {"browserName": "MiniBrowser"}}}
        )["sessionId"]
        request("POST", f"/session/{session}/timeouts", {"script": 120000})
        request("POST", f"/session/{session}/window/rect", {"width": 900, "height": 760})
        request("POST", f"/session/{session}/url", {"url": origin + "/tests/dom/"})
        for _ in range(100):
            if js("return !!window.runDomChecks"):
                break
            time.sleep(0.1)
        else:
            raise AssertionError("DOM fixture did not initialize")
        owned = []
        for window_id in (
            subprocess.check_output(
                ["xdotool", "search", "--onlyvisible", "--class", "MiniBrowser"], timeout=10
            )
            .decode()
            .split()
        ):
            pid = int(subprocess.check_output(["xdotool", "getwindowpid", window_id], timeout=10))
            if os.getpgid(pid) == os.getpgid(driver_pid):
                owned.append((window_id, pid))
        assert len(owned) == 1, owned
        subprocess.run(["xdotool", "windowfocus", "--sync", owned[0][0]], check=True, timeout=10)
        assert js("return document.hasFocus()")
        report = request(
            "POST",
            f"/session/{session}/execute/async",
            {
                "script": "const done=arguments[arguments.length-1]; runDomChecks().then(done, e=>done({passed:false,error:String(e)}));",
                "args": [],
            },
        )
        if report.get("passed"):
            report["lifecycle"] = []
            for mode in (
                [
                    f"bootstrap={stage}-dispose-{outcome}"
                    for stage in ["profile", "hello"]
                    for outcome in ["success", "failure"]
                ]
                + ["bootstrap=hello-disconnect-failure"]
                + [
                    "lifecycle=dispose-success",
                    "lifecycle=dispose-failure",
                    "lifecycle=disconnect-failure",
                    "lifecycle=blocked-config",
                    "lifecycle=setup-escape",
                    "reader=metadata",
                    "reader=pagination",
                    "reader=offline",
                    "reader=selection",
                    "reader=seen",
                ]
                + [
                    f"reader=boundary-{boundary}-{stage}-{outcome}"
                    for boundary in ["dispose", "disconnect"]
                    for stage in [
                        "get",
                        "fetch",
                        "refetch",
                        "operation",
                        "record",
                        "seen_submit",
                        "seen_find",
                        "seen_refresh",
                        "seen_list",
                        "seen_poll",
                        "poll_refresh",
                        "poll_list",
                    ]
                    for outcome in ["success", "failure"]
                ]
                + [
                    "workspace=projection",
                    "workspace=missing-submit",
                    "workspace=missing-poll",
                    "workspace=stale-get",
                    "workspace=stale-search",
                    "workspace=stale-refetch",
                    "workspace=fresh-refetch",
                    "workspace=stale-submit",
                    "workspace=stale-poll",
                ]
                + [
                    f"workspace=list-{boundary}-{outcome}"
                    for boundary in ["dispose", "disconnect"]
                    for outcome in ["success", "failure"]
                ]
                + [
                    f"business={kind}-{stage}-dispose-{outcome}"
                    for kind, stages in [
                        ("setup", ["save", "restart"]),
                        ("password", ["save", "restart"]),
                        ("maintenance", ["export", "backup", "preview", "apply"]),
                    ]
                    for stage in stages
                    for outcome in ["success", "failure"]
                ]
                + [
                    f"business={kind}-{stage}-{boundary}-{outcome}"
                    for kind, stages in [
                        ("password", ["save", "restart"]),
                        ("maintenance", ["export", "backup", "preview", "apply"]),
                    ]
                    for stage in stages
                    for boundary in ["reopen", "closed"]
                    for outcome in ["success", "failure"]
                ]
                + [
                    f"business=maintenance-{stage}-disconnect-{outcome}"
                    for stage in ["export", "backup", "preview", "apply"]
                    for outcome in ["success", "failure"]
                ]
                + [
                    "business=setup-retry",
                    "business=password-disconnected",
                    "business=shell-close-focus",
                ]
                + ["visual=720", "visual=900"]
                + [
                    f"narrow={width}&state-theme={theme}"
                    for width in [360, 719, 720, 721, 1100]
                    for theme in ["light", "dark"]
                ]
            ):
                request("POST", f"/session/{session}/frame", {"id": None})
                if mode.startswith("narrow="):
                    request(
                        "POST",
                        f"/session/{session}/window/rect",
                        {
                            "width": max(900, int(mode.split("=", 1)[1].split("&")[0])),
                            "height": 820,
                        },
                    )
                elif mode.startswith("visual="):
                    request(
                        "POST",
                        f"/session/{session}/window/rect",
                        {
                            "width": int(mode.split("=")[1]),
                            "height": 250
                            if mode == "narrow=360"
                            else 500
                            if mode.endswith("720")
                            else 760,
                        },
                    )
                page = "/tests/dom/viewport.html?" if mode.startswith("narrow=") else "/tests/dom/?"
                request("POST", f"/session/{session}/url", {"url": origin + page + mode})
                if mode.startswith("narrow="):
                    request("POST", f"/session/{session}/frame", {"id": 0})
                for _ in range(100):
                    if js("return !!window.runDomChecks"):
                        break
                    time.sleep(0.1)
                else:
                    raise AssertionError("lifecycle fixture did not initialize")
                subprocess.run(
                    ["xdotool", "windowfocus", "--sync", owned[0][0]], check=True, timeout=10
                )
                assert js("return document.hasFocus()")
                result = request(
                    "POST",
                    f"/session/{session}/execute/async",
                    {
                        "script": "const done=arguments[arguments.length-1]; runDomChecks().then(done,e=>done({passed:false,error:String(e)}));",
                        "args": [],
                    },
                )
                report["lifecycle"].append(result)
                report["passed"] = report["passed"] and result["passed"]
        if report.get("passed"):
            js(
                "window.__resizeProbe={list:document.querySelector('#message-list'),body:document.querySelector('#reader-body'),selected:document.querySelector('.message-row.selected')?.dataset.messageId,fetches:fixture.count('fetch_body'),seen:fixture.count('set_seen'),opened:fixture.events.filter(e=>e.kind==='opened').length}"
            )
            report["resize_transitions"] = []
            for width in [719, 720, 721, 900, 719]:
                js(f"window.frameElement.style.width='{width}px'")
                time.sleep(0.15)
                state = js(
                    "const p=__resizeProbe,l=document.querySelector('.list-pane').getBoundingClientRect(),r=document.querySelector('.reader-pane').getBoundingClientRect();return {width:innerWidth,stacked:r.top>=l.bottom,stable:p.list===document.querySelector('#message-list')&&p.body===document.querySelector('#reader-body')&&p.selected===document.querySelector('.message-row.selected')?.dataset.messageId&&p.fetches===fixture.count('fetch_body')&&p.seen===fixture.count('set_seen')&&p.opened===fixture.events.filter(e=>e.kind==='opened').length,overflow:document.documentElement.scrollWidth>innerWidth+1}"
                )
                assert (
                    state["width"] == width
                    and state["stable"]
                    and not state["overflow"]
                    and state["stacked"] == (width < 720)
                ), state
                report["resize_transitions"].append(state)
        if report.get("passed"):
            (artifacts / "final.png").write_bytes(
                base64.b64decode(request("GET", f"/session/{session}/screenshot"))
            )
            request("POST", f"/session/{session}/frame", {"id": None})
            request(
                "POST", f"/session/{session}/url", {"url": origin + "/tests/dom/instances.html"}
            )
            for _ in range(100):
                if js("return !!window.runDomChecks"):
                    break
                time.sleep(0.1)
            else:
                raise AssertionError("instances fixture did not initialize")
            result = request(
                "POST",
                f"/session/{session}/execute/async",
                {
                    "script": "const done=arguments[arguments.length-1]; runDomChecks().then(done,e=>done({passed:false,error:String(e)}));",
                    "args": [],
                },
            )
            report["instances"] = result
            report["passed"] = result["passed"]
        report["native_focus"] = {
            "window": owned[0][0],
            "pid": owned[0][1],
            "driver_pid": driver_pid,
        }
        if not (artifacts / "final.png").exists():
            (artifacts / "final.png").write_bytes(
                base64.b64decode(request("GET", f"/session/{session}/screenshot"))
            )
    except Exception as error:
        report.update(passed=False, error=str(error))
    finally:
        if session:
            try:
                request("DELETE", f"/session/{session}")
                report["session_closed"] = True
            except Exception as error:
                report.update(passed=False, cleanup_error=str(error))
        (artifacts / "report.json").write_text(
            json.dumps(report, ensure_ascii=False, indent=2) + "\n"
        )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--driver", required=True)
    p.add_argument("--origin", required=True)
    p.add_argument("--artifacts", type=Path, required=True)
    p.add_argument("--driver-pid", type=int, required=True)
    a = p.parse_args()
    raise SystemExit(run(a.driver, a.origin, a.artifacts, a.driver_pid))
