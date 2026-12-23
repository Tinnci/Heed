"""Native input state matrix for the two production mail controls, at page zoom."""

import json
import subprocess
import time
from functools import partial
from pathlib import Path

from component_contrast import contrast
from gui_actions import durable_counts, reach_control
from gui_zoom import current_report

ZOOMS = [1, 1.25, 1.5, 2]
THEMES = ["light", "dark"]
STATES = ["normal", "hover", "pressed", "released", "focus", "focus-hover", "disabled"]


def validate(result):
    expected = {f"z{int(z * 100)}-{theme}" for z in ZOOMS for theme in THEMES}
    cells = result["cells"]
    assert len(cells) == 8 and {c["id"] for c in cells} == expected, "incomplete or duplicate cells"
    for cell in cells:
        pairs = [(s["selector"], s["state"]) for s in cell["states"]]
        required = {
            (selector, state) for selector in ["#search-input", "#more-button"] for state in STATES
        }
        required.add(("#search-input", "text"))
        assert len(pairs) == len(required) and set(pairs) == required, (
            "incomplete or duplicate states"
        )
        assert cell["pagination"] == [
            "space:125:hidden",
            "query:1:hidden",
            "enter:125:hidden",
            "reset:100:enabled",
        ]
        assert cell["durable_before"] == cell["durable_after"], (
            "focus/search/paging wrote opened or Seen"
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
    recover,
):
    assert version == "after" and gtk_scale == 1, "use --zoom-audit after with default GTK scale"
    result = {
        "passed": False,
        "scope": "two controls; native pointer/keyboard; synthetic disabled state",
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

    def type_text(value):
        native("type", "--clearmodifiers", "--", value)

    def park():
        native("mousemove", "--window", window, 1090, 10)

    def point(selector, zoom):
        r = js(
            "return document.querySelector("
            + json.dumps(selector)
            + ").getBoundingClientRect().toJSON()"
        )
        assert r["top"] >= 0 and r["bottom"] <= 760 / zoom + 0.001, r
        native(
            "mousemove",
            "--window",
            window,
            round((r["left"] + r["width"] / 2) * zoom),
            round((r["top"] + r["height"] / 2) * zoom),
        )

    reach = partial(reach_control, js, key)

    durable = partial(durable_counts, database)

    def count():
        return js("return document.querySelectorAll('.message-row').length")

    def reset_query():
        key("slash")
        key("ctrl+a")
        type_text("uniquelistprobe124")
        key("Return")
        wait(lambda: count() == 1, "single cached result")
        assert get("#more-button", "property/hidden")
        key("Escape")
        wait(lambda: count() == 100 and get("#more-button", "enabled"), "reset 100 rows")

    def sample(cell, selector, state):
        result["current"] = {"cell": cell["id"], "selector": selector, "state": state}
        save()
        computed = js(
            """const e=document.querySelector("""
            + json.dumps(selector)
            + """),s=getComputedStyle(e);
          const role=e.matches(':focus-visible')?'--ring':e.id==='search-input'||document.documentElement.dataset.theme==='dark'?'--input':'--border';
          const probe=document.createElement('span');probe.style.color='var('+role+')';e.parentElement.append(probe);
          const expected=getComputedStyle(probe).color;probe.remove();
          return {rect:e.getBoundingClientRect().toJSON(),shadow:s.boxShadow,background:s.backgroundColor,
            border:s.border,radius:s.borderRadius,padding:s.padding,opacity:s.opacity,role,expected,
            active:e.matches(':active'),hover:e.matches(':hover'),focus:e.matches(':focus'),focusVisible:e.matches(':focus-visible'),
            disabled:e.disabled,hidden:e.hidden,value:e.value??null,scrollY,viewport:{width:innerWidth,height:innerHeight}};"""
        )
        assert computed["shadow"].startswith(computed["expected"] + " "), (state, computed)
        if state in ["focus", "focus-hover"]:
            assert computed["focusVisible"], computed
        if state in ["hover", "focus-hover", "pressed"]:
            assert computed["hover"], computed
        if state == "pressed":
            assert computed["active"], computed
        if state == "released":
            assert not computed["active"], computed
        if state == "disabled":
            assert computed["disabled"] and float(computed["opacity"]) < 1, computed
        if state == "text":
            assert computed["value"] == "focus-state-probe", computed
        if state == "normal" and selector == "#search-input":
            assert computed["value"] == "", computed
        colors = (
            None
            if state == "disabled"
            else contrast(js, selector, focus=state in ["focus", "focus-hover"])
        )
        filename = f"{cell['id']}-{selector[1:]}-{state}.png"
        capture(filename)
        cell["states"].append(
            {
                "selector": selector,
                "state": state,
                "computed": computed,
                "contrast": colors,
                "synthetic": state == "disabled",
                "screenshot": filename,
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
                    "pagination": [],
                    "durable_before": durable(),
                }
                result["current_cell"] = cell
                save()
                for selector in ["#search-input", "#more-button"]:
                    reach(selector)
                    js("document.activeElement.blur()")
                    park()
                    sample(cell, selector, "normal")
                    point(selector, zoom)
                    sample(cell, selector, "hover")
                    native("mousedown", 1)
                    try:
                        sample(cell, selector, "pressed")
                    finally:
                        park()
                        native("mouseup", 1)
                    sample(cell, selector, "released")
                    reach(selector)
                    park()
                    sample(cell, selector, "focus")
                    point(selector, zoom)
                    sample(cell, selector, "focus-hover")
                    if selector == "#search-input":
                        key("ctrl+a")
                        type_text("focus-state-probe")
                        sample(cell, selector, "text")
                        key("ctrl+a")
                        key("BackSpace")
                        key("Return")
                        wait(lambda: count() == 100, "empty search remains usable")
                    before = count()
                    js(
                        "document.activeElement.blur();document.querySelector("
                        + json.dumps(selector)
                        + ").disabled=true"
                    )
                    try:
                        point(selector, zoom)
                        native("click", 1)
                        sample(cell, selector, "disabled")
                        assert (
                            count() == before
                            and js("return document.activeElement.id") != selector[1:]
                        ), "disabled activated"
                    finally:
                        js("document.querySelector(" + json.dumps(selector) + ").disabled=false")
                reach("#more-button")
                key("space")
                wait(lambda: count() == 125, "Space loads next page")
                assert get("#more-button", "property/hidden")
                cell["pagination"].append("space:125:hidden")
                reset_query()
                cell["pagination"].append("query:1:hidden")
                reach("#more-button")
                key("Return")
                wait(lambda: count() == 125, "Enter loads next page")
                assert get("#more-button", "property/hidden")
                cell["pagination"].append("enter:125:hidden")
                reset_query()
                cell["pagination"].append("reset:100:enabled")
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
