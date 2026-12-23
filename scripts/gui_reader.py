"""Real packaged reader, native keys and clipboard; synthetic isolated profile only."""

import json
import os
import sqlite3
import subprocess
import time
from pathlib import Path

from component_contrast import contrast, key
from gui_shell import control_probe
from gui_theme import ThemeProbe


def exercise(request, session, get, click, element, wait_for, capture, database, app_pid):
    js, states = control_probe(request, session, element)
    theme = ThemeProbe(request, lambda: session, get, click, wait_for, capture, database)
    proc_env = dict(
        x.split(b"=", 1)
        for x in Path(f"/proc/{app_pid}/environ").read_bytes().split(b"\0")
        if b"=" in x
    )
    clip_env = {
        **os.environ,
        **{
            k: proc_env[k.encode()].decode()
            for k in ["DISPLAY", "XAUTHORITY"]
            if k.encode() in proc_env
        },
    }

    def durable():
        with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
            return {
                "opened": db.execute(
                    "SELECT entry_id FROM interaction_events WHERE kind='opened' ORDER BY sequence"
                ).fetchall(),
                "operations": db.execute("SELECT * FROM operation_outbox ORDER BY id").fetchall(),
            }

    def geometry():
        return js("""const pane=document.querySelector('.reader-pane'),body=document.querySelector('#reader-body');
          const rect=s=>document.querySelector(s).getBoundingClientRect().toJSON();
          return {viewport:{width:innerWidth,height:innerHeight},pane:rect('.reader-pane'),header:rect('.reader-header'),body:rect('#reader-body'),
            subject:rect('#reader-subject'),sender:rect('#reader-sender'),scroll:pane.scrollTop,
            bodyFont:parseFloat(getComputedStyle(body).fontSize),line:parseFloat(getComputedStyle(body).lineHeight),
            scrollWidth:document.documentElement.scrollWidth,totalBeforeBody:body.getBoundingClientRect().top-pane.getBoundingClientRect().top};""")

    def copy(selector):
        expected = get(selector)
        js(
            f"const e=document.querySelector({json.dumps(selector)}),r=document.createRange();r.selectNodeContents(e);const s=getSelection();s.removeAllRanges();s.addRange(r)"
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
                            {"type": "keyDown", "value": "\ue009"},
                            {"type": "keyDown", "value": "c"},
                            {"type": "keyUp", "value": "c"},
                            {"type": "keyUp", "value": "\ue009"},
                        ],
                    }
                ]
            },
        )
        actual = subprocess.check_output(
            ["xclip", "-selection", "clipboard", "-o"], env=clip_env, timeout=5
        ).decode()
        assert actual == expected, (selector, len(actual), len(expected))
        js("getSelection().removeAllRanges()")
        return {"characters": len(actual), "nativeClipboardMatches": True}

    report = {"realRpc": True, "nativeClipboard": True, "themes": {}}
    for appearance in ["light", "dark"]:
        theme.select(appearance)
        samples = []
        for index, label in [(2, "long-chinese"), (4, "unbroken-fields-body"), (5, "ordinary")]:
            opened_before = len(durable()["opened"])
            js(
                f"document.querySelector('.message-row:nth-child({index})').scrollIntoView({{block:'nearest'}})"
            )
            click(f".message-row:nth-child({index})")
            wait_for(
                lambda: (
                    f"Cached body {126 - index}" in get("#reader-body")
                    and len(durable()["opened"]) == opened_before + 1
                ),
                "reader body and explicit opened",
            )
            # Measure before any focus or scrolling can bring the body into view.
            g = geometry()
            g["case"] = label
            assert g["scroll"] == 0 and g["header"]["height"] <= 220, g
            assert (
                g["body"]["top"] >= g["pane"]["top"]
                and g["body"]["top"] + g["line"] <= g["pane"]["bottom"]
            ), g
            assert (
                g["bodyFont"] >= 15
                and g["line"] >= 25.5
                and g["scrollWidth"] == g["viewport"]["width"]
            ), g
            assert g["subject"]["height"] <= 56 and g["sender"]["height"] <= 20, g
            samples.append(g)
            capture(f"reader-{appearance}-{label}.png")
            if get("#operation-state"):
                g["operationColor"] = contrast(js, "#operation-state")
            before = durable()
            js("document.querySelector('#reader-details-trigger').focus()")
            key(request, session, "\ue007")
            assert get(".reader-details", "property/open")
            assert get("#reader-full-subject") == get("#reader-subject") and get(
                "#reader-full-sender"
            ) == get("#reader-sender")
            key(request, session, "\ue004")
            assert js("return document.activeElement.matches('.reader-details-panel')")
            bounds = js(
                "return document.querySelector('.reader-details-panel').getBoundingClientRect().toJSON()"
            )
            assert (
                0 <= bounds["top"] < bounds["bottom"] <= g["viewport"]["height"]
                and bounds["right"] <= g["viewport"]["width"]
            ), bounds
            g["details"] = bounds
            g["detailColors"] = [
                contrast(js, s, focus=s == ".reader-details-panel")
                for s in [
                    ".reader-details-panel",
                    ".reader-details-panel dt",
                    "#reader-full-subject",
                    "#reader-full-sender",
                ]
            ]
            assert js("return document.querySelector('.reader-details-panel').scrollTop") == 0
            g["copies"] = {s: copy(s) for s in ["#reader-full-subject", "#reader-full-sender"]}
            for _ in range(20):
                if js(
                    "const e=document.querySelector('.reader-details-panel');return e.scrollTop+e.clientHeight>=e.scrollHeight-2"
                ):
                    break
                key(request, session, "\ue00f")
                time.sleep(0.15)
            assert js(
                "const e=document.querySelector('.reader-details-panel');return e.scrollTop+e.clientHeight>=e.scrollHeight-2"
            )
            capture(f"reader-{appearance}-{label}-details.png")
            key(request, session, "\ue00c")
            assert not get(".reader-details", "property/open")
            assert js("return document.activeElement.id==='reader-details-trigger'")
            assert durable() == before, "metadata is not a read or Seen action"
        report["themes"][appearance] = {
            "cases": samples,
            "states": states(["#seen-button", "#reader-details-trigger"]),
            "text": [
                contrast(js, s)
                for s in ["#reader-subject", "#reader-sender", "#reader-date", "#reader-body"]
            ],
        }
        click("#reader-details-trigger")
        report["themes"][appearance]["expanded"] = contrast(js, "#reader-details-trigger")
        key(request, session, "\ue00c")
        # Labelled layout-only safety combination; backend loss is separately
        # exercised by the real runner after this helper returns.
        js(
            "window.__readerOp=document.querySelector('#operation-state').textContent;document.querySelector('#operation-state').hidden=false;document.querySelector('#operation-state').textContent='无法确认已读操作状态，请重新打开邮件重试。'.repeat(5);document.querySelector('#theme-note').hidden=false;document.querySelector('#theme-note').textContent='本次外观已应用，无法保存；重新打开后可能恢复旧设置。';document.querySelector('#core-recovery').hidden=false"
        )
        try:
            g = geometry()
            g["kind"] = "DOM-injected-operation-theme-recovery-layout"
            report["themes"][appearance]["safetyLayout"] = g
            for selector in ["#reader-details-trigger", "#core-restart"]:
                r = js(
                    f"return document.querySelector({json.dumps(selector)}).getBoundingClientRect().toJSON()"
                )
                assert 0 <= r["top"] < r["bottom"] <= g["viewport"]["height"], r
            assert g["scrollWidth"] == g["viewport"]["width"]
            capture(f"reader-{appearance}-safety-layout.png")
            click("#reader-details-trigger")
            key(request, session, "\ue004")
            panel = js(
                "return document.querySelector('.reader-details-panel').getBoundingClientRect().toJSON()"
            )
            assert 0 <= panel["top"] < panel["bottom"] <= g["viewport"]["height"], panel
            g["details"] = panel
            capture(f"reader-{appearance}-safety-details.png")
            key(request, session, "\ue00c")
        finally:
            js(
                "document.querySelector('#operation-state').textContent=__readerOp;document.querySelector('#operation-state').hidden=!__readerOp;delete window.__readerOp;document.querySelector('#theme-note').hidden=true;document.querySelector('#theme-note').textContent='';document.querySelector('#core-recovery').hidden=true"
            )
    report["resources"] = js("return performance.getEntriesByType('resource').map(e=>e.name)")
    assert not any("example.invalid" in url for url in report["resources"])
    assert (
        js(
            "return document.querySelectorAll('#reader img,#reader script,#reader iframe,#reader a').length"
        )
        == 0
    )
    return report
