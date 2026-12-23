#!/usr/bin/env python3
"""Exercise contextual layout candidates in WebKit; only synthetic in-memory ports."""

import argparse
import base64
import json
import struct
import time
import urllib.error
import urllib.request
from pathlib import Path

from workspace_preview_checks import review


def run(driver, origin, artifacts, driver_pid):
    artifacts.mkdir(parents=True, exist_ok=False)
    session = None
    report = {
        "passed": False,
        "scope": "WebKit development preview, not packaged or real-account acceptance",
        "layouts": [],
    }

    def request(method, route, value=None):
        data = None if value is None else json.dumps(value).encode()
        req = urllib.request.Request(
            driver + route, data=data, method=method, headers={"Content-Type": "application/json"}
        )
        try:
            with urllib.request.urlopen(req, timeout=30) as response:
                result = json.load(response)["value"]
        except urllib.error.HTTPError as error:
            raise RuntimeError(f"{method} {route}: {error.read().decode()}") from error
        if isinstance(result, dict) and result.get("error"):
            raise RuntimeError(result)
        return result

    def execute(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    def until(script):
        for _ in range(100):
            if execute(script):
                return
            time.sleep(0.05)
        raise AssertionError(script)

    def element(selector):
        return next(
            iter(
                request(
                    "POST",
                    f"/session/{session}/element",
                    {"using": "css selector", "value": selector},
                ).values()
            )
        )

    def click(selector):
        request("POST", f"/session/{session}/element/{element(selector)}/click", {})

    def keys(selector, text):
        request("POST", f"/session/{session}/element/{element(selector)}/value", {"text": text})

    def choose(selector, value):
        execute(
            f"const e=document.querySelector({json.dumps(selector)}); e.value={json.dumps(str(value))}; e.dispatchEvent(new Event('change',{{bubbles:true}}));"
        )

    def count_events(prefix):
        return execute(
            f"return document.querySelector('{prefix} .sample-footer').lastElementChild.textContent"
        )

    def capture(prefix, width, height, name):
        execute("document.body.classList.add('capture-sample'); window.scrollTo(0,0)")
        original_rect = request("GET", f"/session/{session}/window/rect")
        try:
            chrome = execute("return {width:outerWidth-innerWidth,height:outerHeight-innerHeight}")
            request(
                "POST",
                f"/session/{session}/window/rect",
                {"width": width + chrome["width"], "height": height + 2 + chrome["height"]},
            )
            request(
                "POST",
                f"/session/{session}/execute/async",
                {
                    "script": "const done=arguments[arguments.length-1]; requestAnimationFrame(()=>requestAnimationFrame(()=>done(true)));",
                    "args": [],
                },
            )
            png = request(
                "GET", f"/session/{session}/element/{element(prefix + ' .sample-host')}/screenshot"
            )
        finally:
            request("POST", f"/session/{session}/window/rect", original_rect)
            execute("document.body.classList.remove('capture-sample')")
        pixels = base64.b64decode(png)
        (artifacts / name).write_bytes(pixels)
        assert struct.unpack(">II", pixels[16:24]) == (width, height + 2), (
            "screenshot must match live sample plus border"
        )

    try:
        session = request(
            "POST", "/session", {"capabilities": {"alwaysMatch": {"browserName": "MiniBrowser"}}}
        )["sessionId"]
        request("POST", f"/session/{session}/window/rect", {"width": 1220, "height": 1000})
        request("POST", f"/session/{session}/url", {"url": origin + "/preview/workspace.html"})
        until("return document.querySelectorAll('[data-entry]').length === 36")
        for layout in ["split", "focus", "stack"]:
            prefix = f'[data-direction="{layout}"]'
            choose("#comparison-view", layout)
            search = prefix + " .sample-search"
            keys(search, "联调 API\ue007")
            until(f"return document.querySelectorAll('{prefix} [data-entry]').length === 1")
            assert (
                execute(f"return document.querySelector('{prefix} [data-entry]').dataset.entry")
                == "preview-2"
            )
            keys(search, "\ue00c")
            until(f"return document.querySelectorAll('{prefix} [data-entry]').length === 12")
            # Focus navigation must not open or mark Seen. Enter uses a native button.
            execute(f"document.querySelector('{prefix} [data-entry]').focus()")
            keys(prefix + ' [data-entry="preview-1"]', "j")
            assert execute("return document.activeElement.dataset.entry") == "preview-2"
            assert count_events(prefix) == "合成 · 0 次打开"
            keys(prefix + ' [data-entry="preview-2"]', "\ue007")
            until(
                f"return document.querySelector('{prefix} .sample-body')?.textContent.includes('联调记录')"
            )
            assert execute("return document.activeElement.className") == "sample-body"
            assert count_events(prefix) == "合成 · 1 次打开"
            keys(prefix + " .sample-body", "\ue00c")
            assert execute("return document.activeElement.dataset.entry") == "preview-2"
            click(prefix + ' [data-entry="preview-1"]')
            until(
                f"return document.querySelector('{prefix} .sample-body')?.textContent.includes('十分钟')"
            )
            before = count_events(prefix)
            for width, height in [(1100, 760), (360, 500)]:
                choose("#comparison-width", width)
                choose("#comparison-height", height)
                for theme in ["light", "dark"]:
                    if execute("return document.documentElement.dataset.theme || 'light'") != theme:
                        click("#comparison-theme")
                    execute(
                        f"document.querySelector('{prefix} .sample-host').scrollIntoView({{block:'start',inline:'nearest'}})"
                    )
                    metrics = execute(f"""
                      const host=document.querySelector('{prefix} .sample-host');
                      const sample=host.querySelector('.sample');
                      const reader=host.querySelector('.sample-reader'), body=host.querySelector('.sample-body');
                      return {{width:host.getBoundingClientRect().width,height:sample.getBoundingClientRect().height,
                        overflow:[...host.querySelectorAll('.sample,.sample-list,.sample-reader,.sample-article,.sample-body')].filter(e=>e.getClientRects().length && e.scrollWidth>e.clientWidth+1).map(e=>e.className),
                        bodyFont:getComputedStyle(body).fontSize,bodyLine:getComputedStyle(body).lineHeight,
                        readerVisible:reader.getClientRects().length>0, listVisible:host.querySelector('.sample-list').getClientRects().length>0}};
                    """)
                    assert metrics["width"] == width and metrics["height"] == height, metrics
                    assert not metrics["overflow"] and metrics["readerVisible"], metrics
                    if width == 360:
                        assert not metrics["listVisible"], metrics
                    assert count_events(prefix) == before, (
                        "theme or resize generated an opened event"
                    )
                    name = f"{layout}-{width}-{height}-{theme}.png"
                    capture(prefix, width, height, name)
                    report["layouts"].append(
                        {"layout": layout, "theme": theme, "metrics": metrics, "screenshot": name}
                    )
            click(prefix + " .back-button")
            assert execute("return document.activeElement.dataset.entry") == "preview-1"
            click(prefix + ' [data-entry="preview-4"]')
            until(
                f"return document.querySelector('{prefix} .sample-body')?.textContent.includes('尚未缓存')"
            )
            click(prefix + " .back-button")
            click(prefix + ' [data-entry="preview-7"]')
            until(
                f"return document.querySelector('{prefix} .sample-body')?.textContent === '这封邮件的正文为空。'"
            )
            click(prefix + " .sample-seen")
            until(
                f"return document.querySelector('{prefix} .sample-operation p')?.textContent === '已在本地保存，重新连接后提交。'"
            )
            assert execute(f"return document.querySelector('{prefix} .sample-seen').disabled")
            click(prefix + " .density-button")
            assert count_events(prefix) == "合成 · 4 次打开"
            # Other candidates have not been touched by this candidate's work.
            for other in ["split", "focus", "stack"]:
                if other == layout:
                    continue
                expected = (
                    "合成 · 4 次打开"
                    if ["split", "focus", "stack"].index(other)
                    < ["split", "focus", "stack"].index(layout)
                    else "合成 · 0 次打开"
                )
                assert count_events(f'[data-direction="{other}"]') == expected
            choose("#comparison-width", 1100)
            choose("#comparison-height", 760)
        # Reset A must leave B's pending state and open count intact.
        choose("#comparison-view", "split")
        click('[data-direction="split"] .sample-caption button')
        until("return document.querySelectorAll('[data-direction=split] [data-entry]').length===12")
        assert count_events('[data-direction="split"]') == "合成 · 0 次打开"
        assert count_events('[data-direction="focus"]') == "合成 · 4 次打开"
        assert execute(
            "return document.querySelector('[data-direction=focus] .sample-seen').disabled"
        )
        report["interactions"] = [
            "literal multi-term search",
            "native Enter once",
            "j focus only",
            "Esc returns row focus",
            "uncached/empty body",
            "pending Seen",
            "theme/resize/density preserve event count",
            "candidate reset isolation",
        ]
        report["review"] = {}
        review(
            request,
            session,
            execute,
            click,
            keys,
            choose,
            until,
            element,
            capture,
            artifacts,
            driver_pid,
            report["review"],
        )
        resources = execute("return performance.getEntriesByType('resource').map(r=>r.name)")
        assert all(url.startswith(origin + "/") or url.startswith("data:") for url in resources), (
            resources
        )
        report["resources_same_origin"] = True
        execute("window.dispatchEvent(new Event('pagehide'))")
        assert execute("return document.querySelectorAll('.sample').length") == 0
        report["unmounted"] = True
        request(
            "POST", f"/session/{session}/url", {"url": origin + "/tests/dom/workspace-preview.html"}
        )
        until("return typeof window.runPreviewLifecycle === 'function'")
        report["lifecycle"] = request(
            "POST",
            f"/session/{session}/execute/async",
            {
                "script": "const done=arguments[arguments.length-1]; window.runPreviewLifecycle().then(done,error=>done({passed:false,error:String(error)}));",
                "args": [],
            },
        )
        assert report["lifecycle"]["passed"], report["lifecycle"]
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
            request("DELETE", f"/session/{session}")
        (artifacts / "report.json").write_text(
            json.dumps(report, ensure_ascii=False, indent=2) + "\n"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", required=True)
    parser.add_argument("--origin", required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--driver-pid", type=int, required=True)  # shared owned-runner contract
    args = parser.parse_args()
    run(args.driver, args.origin, args.artifacts, args.driver_pid)
