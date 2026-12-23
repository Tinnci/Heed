"""Read-only geometry and native page-zoom audit of a real packaged WebView."""

import json
import os
import subprocess
import time
from pathlib import Path

from gui_mail_list import seed_entries
from gui_zoom_interactions import ZoomActions


def current_report(value, expected, viewport):
    """A stale or mismatched report is never evidence for the current request."""
    if value.get("error"):
        raise AssertionError(value)
    return (
        all(value.get(k) == v for k, v in expected.items())
        and value.get("count") == 1
        and value.get("text_only") is False
        and bool(value.get("target"))
        and abs(viewport["width"] * value["zoom"] - value["allocated_width"]) <= 1
        and abs(viewport["height"] * value["zoom"] - value["allocated_height"]) <= 1
    )


def validate_cells(cells, widths):
    expected = {
        f"{w}-z{z}-{theme}"
        for w in widths
        for z in [100, 125, 150, 200]
        for theme in ["light", "dark"]
    }
    actual = [cell["id"] for cell in cells]
    assert len(actual) == len(expected) and set(actual) == expected, (
        "missing, duplicate or unexpected audit cells"
    )


def exercise(
    request,
    session,
    get,
    click,
    element,
    wait,
    capture,
    database,
    control,
    native_report,
    app_pid,
    window,
    version,
    widths,
    artifacts,
    run_id,
    gtk_scale,
    recover=None,
):
    result = {
        "passed": False,
        "cells": [],
        "violations": [],
        "current": {"cell": None, "phase": "initialization"},
    }
    (artifacts / "partial.json").write_text(json.dumps(result, indent=2) + "\n")
    try:
        return _exercise(
            request,
            session,
            get,
            click,
            element,
            wait,
            capture,
            database,
            control,
            native_report,
            app_pid,
            window,
            version,
            widths,
            artifacts,
            run_id,
            gtk_scale,
            recover,
            result,
        )
    except Exception as error:
        result.update(passed=False, error=str(error))
        raise
    finally:
        (artifacts / "partial.json").write_text(json.dumps(result, indent=2) + "\n")


def _exercise(
    request,
    session,
    get,
    click,
    element,
    wait,
    capture,
    database,
    control,
    native_report,
    app_pid,
    window,
    version,
    widths,
    artifacts,
    run_id,
    gtk_scale,
    recover,
    result,
):
    def js(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    process_env = dict(
        part.split(b"=", 1)
        for part in Path(f"/proc/{app_pid}/environ").read_bytes().split(b"\0")
        if b"=" in part
    )
    native_env = {
        **os.environ,
        **{
            key: process_env[key.encode()].decode()
            for key in ["DISPLAY", "XAUTHORITY"]
            if key.encode() in process_env
        },
    }

    def click(selector):
        # WebKitWebDriver element-click coordinates do not account for native zoom.
        # Use the measured CSS rect and native factors on this verified X11 window.
        if selector == "#theme-select" and not get("#tools-dialog", "property/open"):
            click("#tools-button")
            wait(lambda: get("#tools-dialog", "property/open"), "native tools click")
        target = json.dumps(selector)
        js(f"document.querySelector({target}).scrollIntoView({{block:'nearest',inline:'nearest'}})")
        rect = js(
            f"const r=document.querySelector({target}).getBoundingClientRect();return {{x:Math.max(0,r.left)+(Math.min(innerWidth,r.right)-Math.max(0,r.left))/2,y:Math.max(0,r.top)+(Math.min(innerHeight,r.bottom)-Math.max(0,r.top))/2}}"
        )
        state = json.loads(native_report.read_text())
        scale = state["zoom"] * state["gtk_scale"]
        subprocess.run(
            [
                "xdotool",
                "mousemove",
                "--window",
                window,
                str(round(rect["x"] * scale)),
                str(round(rect["y"] * scale)),
                "click",
                "1",
            ],
            env=native_env,
            check=True,
            timeout=10,
        )
        time.sleep(0.15)

    actions = ZoomActions(
        request, session, js, get, click, element, wait, capture, database, native_env, artifacts
    )

    def measure():
        return js("""const rect=e=>e.getBoundingClientRect().toJSON(), list=document.querySelector('#message-list'), pane=document.querySelector('.reader-pane');
          const body=document.querySelector('#reader-body'), rows=[...list.querySelectorAll('.message-row')], lr=rect(list);
          return {viewport:{width:innerWidth,height:innerHeight,dpr:devicePixelRatio,visualScale:visualViewport.scale},
            document:{width:document.documentElement.scrollWidth,height:document.documentElement.scrollHeight,x:scrollX,y:scrollY},
            list:rect(list),pane:rect(pane),body:rect(body),bodyLine:parseFloat(getComputedStyle(body).lineHeight),
            bodyText:body.textContent,bodyWidth:body.scrollWidth,bodyClient:body.clientWidth,paneWidth:pane.scrollWidth,paneClient:pane.clientWidth,bodyScroll:pane.scrollTop,listScroll:list.scrollTop,focus:document.activeElement.id,
            completeRows:rows.filter(e=>{const r=rect(e);return r.top>=Math.max(0,lr.top)&&r.bottom<=Math.min(innerHeight,lr.bottom)}).length,
            rows:rows.slice(0,6).map(e=>({rect:rect(e),text:e.textContent,fields:[...e.querySelectorAll('strong,time,.row-subject,.row-meta')].map(el=>({...rect(el),font:parseFloat(getComputedStyle(el).fontSize),scrollWidth:el.scrollWidth,clientWidth:el.clientWidth}))})),
            controls:['#tools-button','#search-input','#seen-button','#reader-details-trigger'].map(s=>({selector:s,rect:rect(document.querySelector(s))})),
            images:[...document.images].map(e=>({src:e.getAttribute('src'),naturalWidth:e.naturalWidth})),svgCount:document.querySelectorAll('svg').length,
            fonts:{row:getComputedStyle(rows[0]).fontFamily,body:getComputedStyle(body).fontFamily},
            overrides:[...document.querySelectorAll('#app,#app *')].filter(e=>getComputedStyle(e).transform!=='none'||!['1','normal'].includes(getComputedStyle(e).zoom)).map(e=>e.id||e.className),
            cssZoom:getComputedStyle(document.documentElement).zoom,cssTransform:getComputedStyle(document.documentElement).transform};""")

    wait(lambda: js("return document.querySelectorAll('.message-row').length") == 100, "audit rows")
    result.update(
        {
            "version": version,
            "mechanism": "native WebKit set_zoom_level, test-only probe",
            "synthetic": True,
            "opened_phase": "explicit at current zoom"
            if version == "after"
            else "retained reader opened once at first 100% cell; no zoomed interaction acceptance",
            "theme_selection": "native keyboard on production select (after); DOM change for before collection",
            "full_width_matrix": sorted(widths) == [720, 900, 1100, 1440, 1920],
        }
    )
    target = None
    generation = 0
    for width in widths:
        height = 500 if width == 720 else 760
        request("POST", f"/session/{session}/window/rect", {"width": width, "height": height})
        for zoom in [1, 1.25, 1.5, 2]:
            result["current"] = {"cell": f"{width}-z{int(zoom * 100)}", "phase": "native handshake"}
            pending = control.with_suffix(".tmp")
            generation += 1
            pending.write_text(f"{app_pid} {generation} {zoom}")
            pending.replace(control)

            def native_ready():
                if not native_report.exists():
                    return False
                value = json.loads(native_report.read_text())
                viewport = js("return {width:innerWidth,height:innerHeight}")
                expected = {
                    "pid": app_pid,
                    "zoom": zoom,
                    "run": run_id,
                    "generation": generation,
                    "gtk_scale": gtk_scale,
                    "allocated_width": width,
                    "allocated_height": height,
                }
                if target is not None:
                    expected["target"] = target
                return value if current_report(value, expected, viewport) else False

            native = wait(native_ready, "native zoom applied")
            target = native["target"]
            assert not native["text_only"]
            time.sleep(0.2)
            for appearance in ["light", "dark"]:
                generation += 1
                pending.write_text(f"{app_pid} {generation} {zoom}")
                pending.replace(control)
                native = wait(native_ready, "current cell handshake")
                result["current"] = {
                    "cell": f"{width}-z{int(zoom * 100)}-{appearance}",
                    "phase": "theme/open/geometry",
                }
                (artifacts / "partial.json").write_text(json.dumps(result, indent=2) + "\n")
                if version == "after":
                    actions.theme(appearance)
                else:
                    js(
                        "const s=document.querySelector('#theme-select');s.value="
                        + json.dumps(appearance)
                        + ";s.dispatchEvent(new Event('change',{bubbles:true}))"
                    )
                wait(
                    lambda: js("return document.documentElement.dataset.theme") == appearance,
                    "audit theme",
                )
                js(
                    "document.querySelector('#message-list').scrollTop=0;document.querySelector('.reader-pane').scrollTop=0;window.scrollTo(0,0)"
                )
                # The same real cached message at every width/zoom, using the product's click handler.
                # Before layouts can shrink the list below a clickable row. Open
                # once at 100%, then retain that same sample while collecting zoom
                # geometry; never mislabel a clipped-row click as a successful read.
                if version == "after" or not result["cells"]:
                    opens_before = len(actions.durable()["opened"])
                    click(".message-row:nth-child(2)")
                    wait(
                        lambda: len(actions.durable()["opened"]) == opens_before + 1,
                        "current explicit open completed",
                    )
                wait(
                    lambda: (
                        js("return document.querySelector('#reader-body').textContent")
                        == next(e["body"] for e in seed_entries() if e["uid"] == 124)
                    ),
                    "complete cached Chinese body",
                )
                opened = measure()
                if version == "after":
                    capture(f"{width}-z{int(zoom * 100)}-{appearance}-opened.png")
                js(
                    "document.querySelector('#message-list').scrollTop=0;document.querySelector('.reader-pane').scrollTop=0;document.activeElement.blur();window.scrollTo(0,0)"
                )
                overview = measure()
                native = wait(native_ready, "same-cell native geometry")
                name = f"{width}-z{int(zoom * 100)}-{appearance}"
                capture(name + ".png")
                from struct import unpack

                pixels = unpack(">II", (artifacts / (name + ".png")).read_bytes()[16:24])
                assert pixels == (width * gtk_scale, height * gtk_scale), (pixels, native)
                faults = []
                if overview["document"]["width"] > overview["viewport"]["width"] + 1:
                    faults.append("document-horizontal-overflow")
                for row in overview["rows"]:
                    a, b, c, d = row["fields"]
                    if a["width"] < 4 * a["font"] or c["width"] < 4 * c["font"]:
                        faults.append("insufficient-four-CJK-width")
                    if any(f["scrollWidth"] > f["clientWidth"] + 1 for f in [b, d]):
                        faults.append("date-or-state-truncated")
                    if any(
                        f["width"] <= 0
                        or f["left"] < row["rect"]["left"] - 1
                        or f["right"] > row["rect"]["right"] + 1
                        for f in row["fields"]
                    ):
                        faults.append("row-field-clipped")
                    if a["right"] > b["left"] + 1 or c["right"] > d["left"] + 1:
                        faults.append("row-field-overlap")
                    if "缓存" not in row["text"] or not any(
                        x in row["text"] for x in ["未读", "已读"]
                    ):
                        faults.append("missing-visible-state")
                if opened["body"]["width"] <= 0 or opened["pane"]["width"] <= 0:
                    faults.append("reader-zero-width")
                if (
                    opened["body"]["top"] < -1
                    or opened["body"]["top"] + opened["bodyLine"] > opened["viewport"]["height"] + 1
                ):
                    faults.append("opened-body-first-line-outside-viewport")
                if (
                    overview["bodyWidth"] > overview["bodyClient"] + 1
                    or overview["paneWidth"] > overview["paneClient"] + 1
                ):
                    faults.append("reader-horizontal-overflow")
                if width == 720 and zoom == 1 and overview["completeRows"] < 4:
                    faults.append("default-less-than-four-rows")
                assert not overview["overrides"], overview["overrides"]
                assert overview["cssTransform"] == "none" and overview["cssZoom"] in [
                    "1",
                    "normal",
                ], overview
                assert abs(overview["viewport"]["width"] * zoom - native["allocated_width"]) < 3, (
                    native,
                    overview["viewport"],
                )
                cell = {
                    "id": name,
                    "requested_window": {"width": width, "height": height},
                    "native": native,
                    "actual_window": request("GET", f"/session/{session}/window/rect"),
                    "screenshot_pixels": pixels,
                    "overview": overview,
                    "opened": opened,
                    "violations": sorted(set(faults)),
                }
                result["current"] = {"cell": name, "phase": "native interactions", "geometry": cell}
                (artifacts / "partial.json").write_text(json.dumps(result, indent=2) + "\n")
                if version == "after":
                    cell["interaction"] = actions.exercise(
                        name,
                        next(e for e in seed_entries() if e["uid"] == 124),
                        len(result["cells"]),
                        deep=width in [720, 1100] and zoom in [1, 2],
                    )
                result["cells"].append(cell)
                result["violations"] += [
                    {"cell": name, "kind": fault} for fault in cell["violations"]
                ]
                (artifacts / "partial.json").write_text(json.dumps(result, indent=2) + "\n")
    if version == "after" and recover is not None:
        result["current"] = {"cell": "720-z200-dark", "phase": "core recovery"}
        width, height, zoom = 720, 500, 2
        request("POST", f"/session/{session}/window/rect", {"width": width, "height": height})
        generation += 1
        pending.write_text(f"{app_pid} {generation} {zoom}")
        pending.replace(control)
        wait(native_ready, "narrow recovery native zoom")
        actions.theme("dark")
        click(".message-row:nth-child(2)")
        wait(
            lambda: (
                js("return document.querySelector('#reader-body').textContent")
                == next(e["body"] for e in seed_entries() if e["uid"] == 124)
            ),
            "recovery cached body",
        )
        result["recovery"] = recover(click, actions, js)
    result.pop("current", None)
    validate_cells(result["cells"], widths)
    result["passed"] = not result["violations"]
    return result
