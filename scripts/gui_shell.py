"""Native packaged shell acceptance, using a disposable synthetic mail profile."""

import json
import time

from component_contrast import contrast, key
from gui_actions import pointer_actions
from gui_theme import ThemeProbe


def control_probe(request, session, element):
    def js(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    pointer = pointer_actions(request, session, element)

    def states(selectors):
        result = []
        for selector in selectors:
            js("document.activeElement.blur()")
            pointer()
            result.append({"state": "normal", **contrast(js, selector)})
            pointer(selector)
            result.append({"state": "hover", **contrast(js, selector)})
            pointer(selector, down=True)
            try:
                result.append({"state": "active", **contrast(js, selector)})
            finally:
                pointer(up=True)
            key(request, session, "\ue004")
            js(f"document.querySelector({json.dumps(selector)}).focus()")
            result.append({"state": "focus-only", **contrast(js, selector, focus=True)})
        return result

    return js, states


def exercise_sync(request, session, get, click, element, wait_for, capture, database):
    js, states = control_probe(request, session, element)
    theme = ThemeProbe(request, lambda: session, get, click, wait_for, capture, database)
    report = {}
    wait_for(lambda: get("#sync-button", "enabled"), "online sync control")
    for value in ["light", "dark"]:
        theme.select(value)
        report[value] = states(["#sync-button"])
    return report


def exercise(request, session, get, click, element, wait_for, capture, database):
    js, states = control_probe(request, session, element)

    def active():
        return js("return document.activeElement.id")

    def pointer():
        request(
            "POST",
            f"/session/{session}/actions",
            {
                "actions": [
                    {
                        "type": "pointer",
                        "id": "mouse",
                        "parameters": {"pointerType": "mouse"},
                        "actions": [
                            {
                                "type": "pointerMove",
                                "duration": 0,
                                "origin": "viewport",
                                "x": 0,
                                "y": 0,
                            }
                        ],
                    }
                ]
            },
        )

    report = {"keyboard": True, "themes": {}}
    theme = ThemeProbe(request, lambda: session, get, click, wait_for, capture, database)

    def layout(label, minimum_rows=2):
        measured = js("""const rect=s=>document.querySelector(s).getBoundingClientRect().toJSON();
          const list=document.querySelector('#message-list');list.scrollTop=0;
          return {viewport:{width:innerWidth,height:innerHeight},scrollWidth:document.documentElement.scrollWidth,
            scrollHeight:document.documentElement.scrollHeight,topbar:rect('.topbar'),shell:rect('#app-shell-root'),
            themeNote:rect('#theme-note'),recovery:rect('#core-recovery'),list:rect('#message-list'),
            search:rect('#search-form'),pagination:rect('#more-button'),restart:rect('#core-restart'),
            rows:[...list.querySelectorAll('.message-row')].slice(0,3).map(e=>e.getBoundingClientRect().toJSON())};""")
        measured["label"] = label
        assert (
            measured["scrollWidth"] == measured["viewport"]["width"]
            and measured["scrollHeight"] == measured["viewport"]["height"]
        ), measured
        complete = [
            r
            for r in measured["rows"]
            if r["top"] >= measured["list"]["top"] and r["bottom"] <= measured["list"]["bottom"]
        ]
        assert len(complete) >= minimum_rows, measured
        for item in ["search", "pagination"] + (
            ["restart"] if measured["recovery"]["height"] else []
        ):
            r = measured[item]
            assert 0 <= r["top"] < r["bottom"] <= measured["viewport"]["height"], measured
        return measured

    def stress(value):
        # Layout-only text injection, not a claim about backend state. Theme save
        # failures use the real controller with only this WebView's storage mocked.
        result = {"kind": "labelled DOM layout stress and scoped storage fault", "layouts": []}
        js("""window.__shellTexts=['sync-state','sync-summary','sync-error','sync-guidance','core-recovery-message'].map(id=>[id,document.getElementById(id).textContent]);
          window.__shellSetItem=Storage.prototype.setItem;""")

        def restore_text():
            js(
                "for(const [id,text] of __shellTexts)document.getElementById(id).textContent=text; document.querySelector('#core-recovery').hidden=true"
            )

        def long_summary():
            js(
                "for(const id of ['sync-state','sync-summary'])document.getElementById(id).textContent='暂时无法连接，等待下一次同步尝试。'.repeat(12)"
            )

        def long_error():
            js(
                "document.querySelector('#sync-error').textContent='UNKNOWN_SYNTHETIC_ERROR_'.repeat(35);document.querySelector('#sync-guidance').textContent='这是合成长错误说明，请检查本地服务并在工具与外观中更新登录密码。'.repeat(12)"
            )

        def details(label):
            js("document.querySelector('#tools-button').focus()")
            key(request, session, "\ue004", shift=True)
            assert js("return document.activeElement.matches('.sync-details summary')"), active()
            key(request, session, "\ue007")
            panel = js(
                "const e=document.querySelector('.sync-panel');return {rect:e.getBoundingClientRect().toJSON(),scrollHeight:e.scrollHeight,clientHeight:e.clientHeight,scrollWidth:e.scrollWidth,clientWidth:e.clientWidth}"
            )
            assert (
                0 <= panel["rect"]["top"] < panel["rect"]["bottom"] <= js("return innerHeight")
                and panel["scrollWidth"] == panel["clientWidth"]
            ), panel
            key(request, session, "\ue004")
            assert js("return document.activeElement.classList.contains('sync-panel')")
            # Give WebKit bounded native PageDown steps; an immediate End after
            # reopening reused content may retain an earlier scroll position.
            panel["keyboardScroll"] = []
            for _ in range(12):
                current = js(
                    "const e=document.querySelector('.sync-panel');return {top:e.scrollTop,client:e.clientHeight,scroll:e.scrollHeight}"
                )
                panel["keyboardScroll"].append(current)
                if current["top"] + current["client"] >= current["scroll"] - 2:
                    break
                key(request, session, "\ue00f")
                time.sleep(0.2)
            try:
                wait_for(
                    lambda: js(
                        "const e=document.querySelector('.sync-panel');return e.scrollTop+e.clientHeight>=e.scrollHeight-2"
                    ),
                    "details keyboard end",
                )
            except Exception:
                capture(f"shell-{value}-{label}-scroll-failure.png")
                print(
                    json.dumps(
                        js(
                            "const e=document.querySelector('.sync-panel');return {active:document.activeElement.outerHTML,open:document.querySelector('.sync-details').open,top:e.scrollTop,client:e.clientHeight,scroll:e.scrollHeight}"
                        )
                    )
                )
                raise
            capture(f"shell-{value}-{label}-details.png")
            key(request, session, "\ue00c")
            assert active() == "" and not get(".sync-details", "property/open")
            return panel

        try:
            long_summary()
            result["layouts"].append(layout("long-summary"))
            result["longSummaryPanel"] = details("long-summary")
            restore_text()
            long_error()
            result["layouts"].append(layout("long-error"))
            result["longErrorPanel"] = details("long-error")
            restore_text()
            js(
                "Storage.prototype.setItem=function(k,v){if(k==='heed.theme.v1')throw new Error('synthetic shell storage failure');return __shellSetItem.call(this,k,v)}"
            )
            theme.select("dark" if value == "light" else "light")
            theme.select(value)
            wait_for(lambda: "无法保存" in get("#theme-note"), "real theme controller warning")
            result["layouts"].append(layout("theme-storage-failure"))
            result["errorColor"] = contrast(js, "#theme-note")
            click("#tools-button")
            assert get("#tools-theme-note", "displayed")
            result["modalErrorColor"] = contrast(js, "#tools-theme-note")
            capture(f"shell-{value}-storage-tools.png")
            key(request, session, "\ue00c")
            long_summary()
            long_error()
            js("document.querySelector('#core-recovery').hidden=false")
            result["layouts"].append(layout("combined-storage-long-status-error-recovery", 1))
            result["recoveryColor"] = contrast(js, "#core-recovery-message")
            result["recoveryStates"] = states(["#core-restart"])
            capture(f"shell-{value}-combined.png")
            result["combinedPanel"] = details("combined")
        finally:
            restore_text()
            js(
                "Storage.prototype.setItem=__shellSetItem;delete window.__shellSetItem;delete window.__shellTexts"
            )
            theme.select("system")
            theme.select(value)
        assert get("#theme-note", "property/hidden") and get("#tools-theme-note", "property/hidden")
        return result

    wait_for(
        lambda: get("#tools-button", "displayed") and "离线" in get("#sync-state"), "shell ready"
    )
    for value in ["light", "dark"]:
        theme.select(value)
        geometry = js("""return {viewport:{width:innerWidth,height:innerHeight},topbar:document.querySelector('.topbar').getBoundingClientRect().toJSON(),
          scrollWidth:document.documentElement.scrollWidth,scrollHeight:document.documentElement.scrollHeight,
          tools:document.querySelector('#tools-button').getBoundingClientRect().toJSON(),
          summary:document.querySelector('.sync-details summary').getBoundingClientRect().toJSON()};""")
        assert (
            geometry["topbar"]["height"] <= 64
            and geometry["scrollWidth"] == geometry["viewport"]["width"]
            and geometry["scrollHeight"] == geometry["viewport"]["height"]
        ), geometry
        ordinary = layout("ordinary")
        toolbar_states = states(["#tools-button", ".sync-details summary"])
        if get(".sync-details", "property/open"):
            click(".sync-details summary")
        js("document.querySelector('#tools-button').focus()")
        key(request, session, "\ue007")
        wait_for(lambda: active() == "tools-close", "native Enter opens tools with autofocus")
        for target in ["theme-select", "export-button", "password-button", "tools-close"]:
            key(request, session, "\ue004")
            if target == "tools-close" and active() == "tools-dialog":
                report["native_dialog_focus_stop"] = True
                key(request, session, "\ue004")
            assert active() == target, (target, active())
        key(request, session, "\ue004", shift=True)
        if active() == "tools-dialog":
            key(request, session, "\ue004", shift=True)
        assert active() == "password-button"
        for target in ["export-button", "theme-select", "tools-close", "password-button"]:
            key(request, session, "\ue004", shift=True)
            if active() == "tools-dialog":
                key(request, session, "\ue004", shift=True)
            assert active() == target, (target, active())
        for letter in ["j", "k", "u", "/", "?"]:
            key(request, session, letter)
            assert active() == "password-button"
        tool_states = states(["#tools-close", "#export-button", "#password-button"])
        # Native select's popup is covered by ThemeProbe; sample only stable
        # normal/focus computed styles here, never pretend its OS popup is HTML.
        pointer()
        key(request, session, "\ue004")
        js("document.querySelector('#theme-select').focus()")
        tool_states.append({"state": "select-focus", **contrast(js, "#theme-select", focus=True)})
        bounds = js(
            "const e=document.querySelector('#tools-dialog');const r=e.getBoundingClientRect();return {rect:r.toJSON(),scrollWidth:e.scrollWidth,width:e.clientWidth}"
        )
        assert (
            bounds["rect"]["top"] >= 0
            and bounds["rect"]["bottom"] <= geometry["viewport"]["height"]
            and bounds["scrollWidth"] == bounds["width"]
        ), bounds
        capture(f"shell-{value}-tools.png")
        key(request, session, "\ue00c")
        wait_for(lambda: not get("#tools-dialog", "property/open"), "tools Escape")
        assert active() == "tools-button"
        click(".sync-details summary")
        expanded = contrast(js, ".sync-details summary")
        panel = js("return document.querySelector('.sync-panel').getBoundingClientRect().toJSON()")
        assert (
            0 <= panel["left"] < panel["right"] <= geometry["viewport"]["width"]
            and 0 <= panel["top"] < panel["bottom"] <= geometry["viewport"]["height"]
        ), panel
        capture(f"shell-{value}-sync.png")
        key(request, session, "\ue00c")
        assert not get(".sync-details", "property/open")
        report["themes"][value] = {
            "geometry": geometry,
            "ordinary": ordinary,
            "dialog": bounds,
            "syncPanel": panel,
            "expandedSummary": expanded,
            "states": toolbar_states + tool_states,
            "stress": stress(value),
        }
    return report
