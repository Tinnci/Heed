"""Native input checks at the measured zoom; no production state injection."""

import json
import sqlite3
import subprocess
import time


class ZoomActions:
    def __init__(
        self,
        request,
        session,
        js,
        get,
        click,
        element,
        wait,
        capture,
        database,
        native_env,
        artifacts,
    ):
        self.request, self.session, self.js, self.get = request, session, js, get
        self.click, self.element, self.wait, self.capture = click, element, wait, capture
        self.database, self.env = database, native_env
        self.artifacts = artifacts

    def key(self, value, shift=False):
        name = {
            "\ue004": "Tab",
            "\ue007": "Return",
            "\ue00c": "Escape",
            "\ue00f": "Next",
            "\ue011": "Home",
            "\ue015": "Down",
            "/": "slash",
        }.get(value, value)
        subprocess.run(
            ["xdotool", "key", "--clearmodifiers", ("shift+" if shift else "") + name],
            env=self.env,
            check=True,
            timeout=10,
        )
        time.sleep(0.08)
        with (self.artifacts / "native-keys.jsonl").open("a") as output:
            output.write(
                json.dumps(
                    {
                        "key": value,
                        "shift": shift,
                        "state": self.js(
                            "return {active:document.activeElement.outerHTML.slice(0,240),sync:document.querySelector('.sync-details').open,reader:document.querySelector('.reader-details').open}"
                        ),
                    }
                )
                + "\n"
            )

    def durable(self):
        with sqlite3.connect(f"{self.database.as_uri()}?mode=ro", uri=True) as db:
            return {
                "opened": db.execute(
                    "SELECT entry_id FROM interaction_events WHERE kind='opened' ORDER BY sequence"
                ).fetchall(),
                "operations": db.execute("SELECT * FROM operation_outbox ORDER BY id").fetchall(),
            }

    def active(self):
        return self.js("return document.activeElement.id")

    def visible(self, selector):
        value = self.js(
            """const e=document.querySelector("""
            + json.dumps(selector)
            + """);const r=e.getBoundingClientRect();
          let l=0,t=0,b=innerHeight,rr=innerWidth;
          for(let p=e.parentElement;p;p=p.parentElement){const s=getComputedStyle(p),q=p.getBoundingClientRect();
            if(['auto','scroll','hidden','clip'].includes(s.overflowY)){t=Math.max(t,q.top);b=Math.min(b,q.bottom)}
            if(['auto','scroll','hidden','clip'].includes(s.overflowX)){l=Math.max(l,q.left);rr=Math.min(rr,q.right)}}
          return {rect:r.toJSON(),clip:{l,t,b,r:rr},full:r.width>0&&r.height>0&&r.left>=l-1&&r.right<=rr+1&&r.top>=t-1&&r.bottom<=b+1};"""
        )
        assert value["full"], (selector, value)
        return value

    def end(self, selector):
        for _ in range(65):
            if self.js(
                "const e=document.querySelector("
                + json.dumps(selector)
                + ");return e.scrollTop+e.clientHeight>=e.scrollHeight-2"
            ):
                break
            self.key("\ue00f")
        else:
            raise AssertionError("native PageDown did not reach end: " + selector)
        return self.js(
            "const e=document.querySelector("
            + json.dumps(selector)
            + ");return {top:e.scrollTop,height:e.clientHeight,total:e.scrollHeight}"
        )

    def copy(self, selector, expected):
        self.js(
            "const r=document.createRange();r.selectNodeContents(document.querySelector("
            + json.dumps(selector)
            + "));const s=getSelection();s.removeAllRanges();s.addRange(r)"
        )
        subprocess.run(
            ["xdotool", "key", "--clearmodifiers", "ctrl+c"], env=self.env, check=True, timeout=10
        )
        actual = subprocess.check_output(
            ["xclip", "-selection", "clipboard", "-o"], env=self.env, timeout=5
        ).decode()
        assert actual == expected, (selector, len(actual), len(expected))
        self.js("getSelection().removeAllRanges()")
        return {"characters": len(actual), "nativeClipboardMatches": True}

    def theme(self, value):
        before = self.durable()
        self.click("#tools-button")
        self.wait(lambda: self.get("#tools-dialog", "property/open"), "tools dialog")
        # The native dialog focuses its close button; Tab reaches the real select.
        self.key("\ue004")
        assert self.active() == "theme-select", self.active()
        self.visible("#theme-select")
        self.key("\ue011")
        for _ in range(["system", "light", "dark"].index(value)):
            self.key("\ue015")
        self.key("\ue004")
        self.wait(
            lambda: self.get("#theme-select", "property/value") == value, "native theme selection"
        )
        self.key("\ue00c")
        self.wait(lambda: not self.get("#tools-dialog", "property/open"), "close tools")
        assert self.active() == "tools-button"
        assert before == self.durable(), "tools/theme is not a read or Seen"

    def exercise(self, cell, expected, index, deep=False):
        report = {
            "nativeKeys": True,
            "controlPointer": "owned X11 window; CSS rect converted with native zoom and GTK scale; scrollIntoView only for target positioning",
        }
        # Shortcut navigation must not open, fetch or change Seen; no scripted
        # focus/scroll between the native Enter and returned-row assertions.
        self.key("/")
        assert self.active() == "search-input"
        self.key("\ue00c")
        self.wait(
            lambda: self.js("return document.activeElement.matches('.message-row:nth-child(2)')"),
            "return to selected row",
        )
        before = self.durable()
        self.key("j")
        self.key("k")
        assert self.js("return document.activeElement.matches('.message-row:nth-child(2)')")
        assert before == self.durable(), "j/k must only move focus"
        self.key("\ue007")
        self.wait(
            lambda: (
                self.active() == "reader-body"
                and len(self.durable()["opened"]) == len(before["opened"]) + 1
            ),
            "native keyboard open",
        )
        geometry = self.js(
            "const b=document.querySelector('#reader-body'),r=b.getBoundingClientRect();return {top:r.top,line:parseFloat(getComputedStyle(b).lineHeight),height:innerHeight,text:b.textContent}"
        )
        assert (
            0 <= geometry["top"] + 1
            and geometry["top"] + geometry["line"] <= geometry["height"] + 1
        ), geometry
        assert geometry["text"] == expected["body"]
        report["keyboardOpened"] = {k: v for k, v in geometry.items() if k != "text"}
        if deep:
            report["bodyEnd"] = self.end(".reader-pane")
            self.capture(cell + "-body-end.png")
            report["bodyCopy"] = self.copy("#reader-body", expected["body"])
        self.key("\ue00c")
        assert self.js("return document.activeElement.matches('.message-row:nth-child(2)')")
        report["returnedRow"] = self.visible(".message-row:nth-child(2)")
        before = self.durable()
        self.click("#reader-details-trigger")
        self.key("\ue004")
        assert self.js("return document.activeElement.matches('.reader-details-panel')")
        report["details"] = self.visible(".reader-details-panel")
        assert self.js(
            "const e=document.querySelector('.reader-details-panel');return e.scrollWidth<=e.clientWidth+1"
        )
        assert (
            self.js("return document.querySelector('#reader-full-subject').textContent")
            == expected["subject"]
            and self.js("return document.querySelector('#reader-full-sender').textContent")
            == expected["sender"]
        )
        report["detailEnd"] = self.end(".reader-details-panel")
        if deep:
            self.capture(cell + "-details.png")
            report["metadataCopies"] = {
                s: self.copy(s, text)
                for s, text in [
                    ("#reader-full-subject", expected["subject"]),
                    ("#reader-full-sender", expected["sender"]),
                ]
            }
        self.key("\ue00c")
        assert self.active() == "reader-details-trigger"
        assert not self.get(".reader-details", "property/open")
        self.key("/")
        for _ in range(3):
            self.key("\ue004", shift=True)
        assert self.js("return document.activeElement.matches('.sync-details summary')"), self.js(
            "return document.activeElement.outerHTML"
        )
        self.key("\ue007")
        self.key("\ue004")
        assert self.js("return document.activeElement.matches('.sync-panel')"), self.js(
            "return document.activeElement.outerHTML"
        )
        report["syncDetails"] = self.visible(".sync-panel")
        self.end(".sync-panel")
        self.key("\ue00c")
        assert not self.get(".sync-details", "property/open")
        assert before == self.durable(), "details are not read or Seen actions"
        report["syncDisabledReason"] = "synthetic offline profile has no server worker"
        assert not self.get("#sync-button", "enabled")
        # Native text input and form submission perform the actual local query.
        self.key("/")
        self.request(
            "POST",
            f"/session/{self.session}/element/{self.element('#search-input')}/value",
            {"text": "uniquelistprobe124"},
        )
        self.key("\ue007")
        self.wait(lambda: self.get("#message-count") == "1 封", "local query")
        self.key("\ue00c")
        self.wait(lambda: self.get("#message-count") == "100+ 封", "clear query")
        self.click("#more-button")
        self.wait(lambda: self.get("#message-count") == "125 封", "pagination")
        report["searchAndPagination"] = True
        # Different synthetic entries keep a genuinely available Seen action in
        # every cell without altering the fixed overview/reader sample.
        self.click(f".message-row:nth-child({index + 10})")
        self.wait(lambda: self.get("#seen-button", "enabled"), "available Seen")
        self.click("#seen-button")
        self.wait(lambda: "已在本地保存" in self.get("#operation-state"), "local Seen pending")
        assert not self.get("#seen-button", "enabled")
        report["seen"] = {
            "disabledAfterLocalAccept": True,
            "explanation": self.get("#operation-state"),
        }
        self.key("/")
        self.key("\ue00c")
        self.wait(lambda: self.get("#message-count") == "100+ 封", "reset page")
        return report
