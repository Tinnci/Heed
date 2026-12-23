"""Original/final package geometry capture; normalized scroll is test-only."""

import json
import math
import subprocess
import time
from functools import partial
from pathlib import Path

from gui_actions import durable_counts, reach_control
from gui_zoom import current_report

ZOOMS = [1, 1.25, 1.5, 2]
THEMES = ["light", "dark"]


FIELDS = [
    "boxSizing",
    "width",
    "height",
    "minWidth",
    "minHeight",
    "maxWidth",
    "maxHeight",
    "paddingTop",
    "paddingRight",
    "paddingBottom",
    "paddingLeft",
    "marginTop",
    "marginRight",
    "marginBottom",
    "marginLeft",
    "borderTopWidth",
    "borderRightWidth",
    "borderBottomWidth",
    "borderLeftWidth",
    "borderTopStyle",
    "borderRightStyle",
    "borderBottomStyle",
    "borderLeftStyle",
    "borderTopLeftRadius",
    "borderTopRightRadius",
    "borderBottomLeftRadius",
    "borderBottomRightRadius",
    "fontFamily",
    "fontSize",
    "fontWeight",
    "lineHeight",
    "letterSpacing",
    "display",
    "position",
    "flexShrink",
]


def validate(result):
    cells = result["cells"]
    expected = {f"z{int(z * 100)}-{t}" for z in ZOOMS for t in THEMES}
    assert len(cells) == 8 and {c["id"] for c in cells} == expected, "incomplete or duplicate cells"
    assert (
        len({(c["native"]["pid"], c["native"]["run"], c["native"]["target"]) for c in cells}) == 1
    )
    assert {c["native"]["generation"] for c in cells} == set(range(1, 9))
    for cell in cells:
        native = cell["native"]
        zoom = int(cell["id"].split("-")[0][1:]) / 100
        assert native["zoom"] == zoom and native["gtk_scale"] == 1
        assert (native["allocated_width"], native["allocated_height"]) == (1100, 760)
        assert native["pid"] > 0 and native["run"] and native["target"] and native["generation"] > 0
        states = cell["states"]
        assert len(states) == 4 and {(s["selector"], s["state"]) for s in states} == {
            (s, t) for s in ["#search-input", "#more-button"] for t in ["normal", "focus"]
        }
        assert cell["durable_before"] == cell["durable_after"] == {"opened": 0, "operations": 0}
        for state in states:
            c = state["computed"]
            assert set(c["box"]) == set(FIELDS), "incomplete box model"
            assert set(c["rect"]) == {"x", "y", "top", "right", "bottom", "left", "width", "height"}
            assert all(math.isfinite(v) for v in c["rect"].values())
            assert c["box"]["height"] == "32px" and c["box"]["boxSizing"] == "border-box"
            for side in ["Top", "Right", "Bottom", "Left"]:
                # WebKit floors the declared 1px stroke in device pixels at fractional zoom.
                expected = {1: "1px", 1.25: "0.8px", 1.5: "0.666667px", 2: "1px"}[zoom]
                assert c["box"]["border" + side + "Width"] == expected
            assert (
                c["rows"] == 100
                and c["value"] in ["", None]
                and c["theme"] == cell["id"].split("-")[1]
            )
            assert c["focusVisible"] == (state["state"] == "focus") and not any(
                c[k] for k in ["hover", "hidden", "disabled"]
            )


ORIGINAL = "2f4442a9d62791806d93be48a8b0b7a116d3557291473c9a1f25c1c936803b44"
FINAL = "d86909c64cfdde43ba3b8d766019467993c73273abe51d7c7971aa9e3344c1a0"


def compare(before, after):
    assert (before["sha256"], after["sha256"]) == (ORIGINAL, FINAL), (
        "wrong baseline or final package"
    )
    assert before["packaged_gui"] and after["packaged_gui"]
    for report in [before, after]:
        assert report["passed"]
        validate(report)
    pairs = []
    for a, b in zip(
        sorted(before["cells"], key=lambda c: c["id"]),
        sorted(after["cells"], key=lambda c: c["id"]),
    ):
        for key in ["zoom", "gtk_scale", "allocated_width", "allocated_height"]:
            assert a["native"][key] == b["native"][key], key
        for x, y in zip(a["states"], b["states"]):
            assert (x["selector"], x["state"]) == (y["selector"], y["state"])
            xc, yc = x["computed"], y["computed"]
            for key in [
                "box",
                "scroll",
                "viewport",
                "ancestors",
                "focus",
                "focusVisible",
                "hover",
                "disabled",
                "hidden",
                "value",
                "placeholder",
                "theme",
                "rows",
            ]:
                assert xc[key] == yc[key], (
                    a["id"],
                    x["selector"],
                    x["state"],
                    key,
                    xc[key],
                    yc[key],
                )
            delta = {k: abs(v - yc["rect"][k]) for k, v in xc["rect"].items()}
            assert max(delta.values()) <= 0.001, delta
            pairs.append(
                dict(cell=a["id"], selector=x["selector"], state=x["state"], rect_delta=delta)
            )
    return {
        "passed": True,
        "pairs": pairs,
        "css_coordinate_tolerance": 0.001,
        "box_model_tolerance": 0,
    }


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
    recover,
):
    assert version == "after" and gtk_scale == 1, "use --zoom-audit after with default GTK scale"
    result = {
        "passed": False,
        "scope": "A1 geometry; native keyboard then explicit identical scroll; not A3/A5 acceptance",
        "cells": [],
        "current": "initialization",
    }

    def save():
        (artifacts / "partial.json").write_text(json.dumps(result, indent=2) + "\n")

    def js(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    process_env = dict(
        part.split(b"=", 1)
        for part in Path(f"/proc/{app_pid}/environ").read_bytes().split(b"\0")
        if b"=" in part
    )
    env = {k.decode(): v.decode() for k, v in process_env.items()}
    result["environment"] = {
        k: env.get(k)
        for k in [
            "GDK_SCALE",
            "GDK_DPI_SCALE",
            "WEBKIT_DISABLE_DMABUF_RENDERER",
            "WEBKIT_DISABLE_COMPOSITING_MODE",
            "LIBGL_ALWAYS_SOFTWARE",
        ]
    }

    def native(*args):
        subprocess.run(["xdotool", *map(str, args)], env=env, check=True, timeout=10)
        time.sleep(0.2)

    def key(value):
        native("key", "--clearmodifiers", value)

    def park():
        native("mousemove", "--window", window, 1090, 10)

    reach = partial(reach_control, js, key)

    durable = partial(durable_counts, database)

    def sample(cell, selector, state):
        result["current"] = {"cell": cell["id"], "selector": selector, "state": state}
        save()
        # Geometry isolation only: normalize scrolling AFTER native keyboard focus.
        # This intentionally does not certify native focus visibility (A3) or A5.
        js(
            "const e=document.querySelector("
            + json.dumps(selector)
            + ");window.scrollTo(0,Math.max(0,Math.round(e.getBoundingClientRect().top+scrollY-120)))"
        )
        time.sleep(0.2)
        computed = js(
            """const e=document.querySelector("""
            + json.dumps(selector)
            + """),s=getComputedStyle(e);
          const fields="""
            + json.dumps(FIELDS)
            + """;
          return {rect:e.getBoundingClientRect().toJSON(),box:Object.fromEntries(fields.map(k=>[k,s[k]])),
            paint:{border:s.border,shadow:s.boxShadow,outline:s.outline,color:s.color,background:s.backgroundColor},
            focus:e.matches(':focus'),focusVisible:e.matches(':focus-visible'),hover:e.matches(':hover'),
            disabled:e.disabled,hidden:e.hidden,value:e.value??null,placeholder:e.getAttribute('placeholder'),
            theme:document.documentElement.dataset.theme,rows:document.querySelectorAll('.message-row').length,
            scroll:{x:scrollX,y:scrollY},viewport:{width:innerWidth,height:innerHeight},
            ancestors:Array.from((function*(n){while(n){yield n;n=n.parentElement}})(e.parentElement)).map(n=>({tag:n.tagName,id:n.id,x:n.scrollLeft,y:n.scrollTop}))};"""
        )
        assert computed["focusVisible"] == (state == "focus"), computed
        assert not computed["hover"] and not computed["disabled"] and not computed["hidden"], (
            computed
        )
        assert computed["rows"] == 100 and computed["value"] in ["", None], computed
        filename = f"{cell['id']}-{selector[1:]}-{state}.png"
        capture(filename)
        # Independent X11 window capture to detect stale WebDriver screenshot frames.
        native_filename = filename.replace(".png", "-native.png")
        subprocess.run(
            [
                "import",
                "-display",
                env["DISPLAY"],
                "-window",
                str(window),
                str(artifacts / native_filename),
            ],
            env=env,
            check=True,
            timeout=10,
        )
        cell["states"].append(
            {
                "selector": selector,
                "state": state,
                "computed": computed,
                "screenshot": filename,
                "native_screenshot": native_filename,
            }
        )
        save()

    generation = 0
    target = None
    save()
    try:
        for zoom in ZOOMS:
            request("POST", f"/session/{session}/window/rect", {"width": 1100, "height": 760})
            for theme in THEMES:
                generation += 1
                pending = control.with_suffix(".tmp")
                pending.write_text(f"{app_pid} {generation} {zoom}")
                pending.replace(control)

                def ready():
                    if not native_report.exists():
                        return False
                    value = json.loads(native_report.read_text())
                    expected = dict(
                        pid=app_pid,
                        run=run_id,
                        generation=generation,
                        zoom=zoom,
                        gtk_scale=1,
                        allocated_width=1100,
                        allocated_height=760,
                    )
                    if target is not None:
                        expected["target"] = target
                    return (
                        value
                        if current_report(
                            value, expected, js("return {width:innerWidth,height:innerHeight}")
                        )
                        else False
                    )

                handshake = wait(ready, "current native zoom")
                target = handshake["target"]
                js(
                    "const e=document.querySelector('#theme-select');e.value="
                    + json.dumps(theme)
                    + ";e.dispatchEvent(new Event('change',{bubbles:true}))"
                )
                wait(lambda: js("return document.documentElement.dataset.theme") == theme, "theme")
                cell = {
                    "id": f"z{int(zoom * 100)}-{theme}",
                    "native": handshake,
                    "states": [],
                    "durable_before": durable(),
                }
                result["current_cell"] = cell
                save()
                for selector in ["#search-input", "#more-button"]:
                    reach(selector)
                    js("document.activeElement.blur()")
                    park()
                    sample(cell, selector, "normal")
                    reach(selector)
                    park()
                    sample(cell, selector, "focus")
                cell["durable_after"] = durable()
                result["cells"].append(cell)
                result.pop("current_cell", None)
                save()
        validate(result)
        result["passed"] = True
        result["current"] = "complete"
        return result
    except Exception as error:
        result["error"] = str(error)
        raise
    finally:
        save()


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description="Compare fixed original/final A1 package reports")
    parser.add_argument("original", type=Path)
    parser.add_argument("final", type=Path)
    args = parser.parse_args()
    print(
        json.dumps(
            compare(json.loads(args.original.read_text()), json.loads(args.final.read_text())),
            indent=2,
        )
    )
