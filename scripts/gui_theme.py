"""Actual packaged WebView theme checks; synthetic UI fault injection is labelled."""

import sqlite3

from component_contrast import contrast


class ThemeProbe:
    def __init__(self, request, session, get, click, wait_for, capture, database):
        self.request, self.session, self.get, self.click = request, session, get, click
        self.wait, self.capture, self.database = wait_for, capture, database
        self.report = {
            "native_theme_sync_enabled": False,
            "native_titlebar_verified": False,
            "real_desktop_system_changes_verified": False,
            "theme_layouts": [],
            "computed_colors": {},
        }

    def js(self, script):
        return self.request(
            "POST", f"/session/{self.session()}/execute/sync", {"script": script, "args": []}
        )

    def key(self, value, shift=False):
        actions = [{"type": "keyDown", "value": "\ue008"}] if shift else []
        actions += [{"type": "keyDown", "value": value}, {"type": "keyUp", "value": value}]
        if shift:
            actions.append({"type": "keyUp", "value": "\ue008"})
        self.request(
            "POST",
            f"/session/{self.session()}/actions",
            {"actions": [{"type": "key", "id": "keyboard", "actions": actions}]},
        )

    def select(self, value):
        self.click("#theme-select")
        self.key("\ue011")
        for _ in range(["system", "light", "dark"].index(value)):
            self.key("\ue015")
        self.key("\ue007")
        self.key("\ue00c")
        if self.get("#tools-dialog", "property/open"):
            self.click("#tools-close")
        self.wait(
            lambda: self.get("#theme-select", "property/value") == value, "theme select " + value
        )
        expected = (
            self.js("return matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'")
            if value == "system"
            else value
        )
        self.wait(
            lambda: self.js("return document.documentElement.dataset.theme") == expected,
            "resolved theme " + expected,
        )
        assert self.js("return getComputedStyle(document.documentElement).colorScheme") == expected

    def layout(self, label):
        state = self.js(
            """return {label:arguments[0], width:innerWidth, height:innerHeight,
          scrollWidth:document.documentElement.scrollWidth, scrollHeight:document.documentElement.scrollHeight,
          headerHeight:document.querySelector('.topbar').getBoundingClientRect().height,
          syncText:document.querySelector("#sync-state").textContent,
          paneHeight:document.querySelector('#workspace').hidden ? document.querySelector('#setup-pane').clientHeight : document.querySelector('#workspace').clientHeight} """.replace(
                "arguments[0]", repr(label)
            )
        )
        assert state["scrollWidth"] == state["width"], state
        assert state["scrollHeight"] == state["height"], state
        assert state["paneHeight"] >= 200, state
        self.report["theme_layouts"].append(state)

    def search(self, value):
        found = self.request(
            "POST",
            f"/session/{self.session()}/element",
            {"using": "css selector", "value": "#search-input"},
        )
        target = found["element-6066-11e4-a52e-4f735466cecf"]
        base = f"/session/{self.session()}/element/{target}"
        self.request("POST", base + "/clear", {})
        if value:
            self.request("POST", base + "/value", {"text": value})
        self.click("#search-form button")

    def durable(self):
        with sqlite3.connect(f"{self.database.as_uri()}?mode=ro", uri=True) as connection:
            connection.execute("BEGIN")
            return {
                "operations": connection.execute(
                    "SELECT * FROM operation_outbox ORDER BY id"
                ).fetchall(),
                "opened": connection.execute(
                    "SELECT * FROM interaction_events WHERE kind='opened' ORDER BY sequence"
                ).fetchall(),
            }

    def colors(self, theme, selectors):
        for selector in selectors:
            # Native WebKit button text may use rgba even when enabled.
            # Composite actual colors with the shared probe instead of parsing
            # only opaque rgb strings (the contrast threshold stays unchanged).
            colors = contrast(self.js, selector)
            self.report["computed_colors"].setdefault(theme, {})[selector] = colors

    def dialogs(self, theme):
        for trigger, dialog, close, focus in [
            ("#shortcuts-button", "#shortcuts-dialog", "#shortcuts-close", "shortcuts-close"),
            ("#export-button", "#export-dialog", "#export-close", "export-close"),
            ("#password-button", "#password-dialog", "#password-cancel", "replacement-password"),
        ]:
            self.click(trigger)
            self.wait(lambda: self.get(dialog, "property/open"), "open " + dialog)
            assert self.js("return document.activeElement.id") == focus
            if dialog == "#password-dialog":
                self.colors(theme, [dialog, "#replacement-password"])
            else:
                self.colors(theme, [dialog, close])
                for key in ["j", "k", "u", "?"]:
                    self.key(key)
                    assert self.js("return document.activeElement.id") == focus
            self.capture(f"theme-{theme}-{dialog[1:]}.png")
            self.key("\ue00c")
            self.wait(lambda: not self.get(dialog, "property/open"), "Escape " + dialog)
            assert self.js("return document.activeElement.id") == (
                "tools-button" if trigger in ("#export-button", "#password-button") else trigger[1:]
            )

    def exercise(self, setup=False):
        self.wait(lambda: self.get("#tools-button", "displayed"), "tools entry")
        assert self.get("#theme-select", "property/value") == "system"
        self.report["initial_system_media_dark"] = self.js(
            "return matchMedia('(prefers-color-scheme: dark)').matches"
        )
        if not setup:
            self.wait(lambda: "离线" in self.get("#sync-state"), "offline theme")
            self.wait(
                lambda: self.js("return document.querySelectorAll('.message-row').length") == 2,
                "theme rows",
            )
            self.click("#tools-button")
            assert self.js("return document.activeElement.id") == "tools-close"
            self.key("\ue004")
            assert self.js("return document.activeElement.id") == "theme-select"
            self.key("\ue004")
            assert self.js("return document.activeElement.id") == "export-button"
            self.key("\ue004", shift=True)
            before = self.durable()
            for key in ["j", "k", "u", "?"]:
                self.key(key)
                assert self.js("return document.activeElement.id") == "theme-select"
                assert not self.get("#shortcuts-dialog", "property/open")
            # Native select keyboard navigation and commit/cancel; no JS change event.
            self.key("\ue011")  # Home
            self.key("\ue015")  # Down to light
            self.key("\ue007")
            self.key("\ue00c")
            self.wait(
                lambda: self.get("#theme-select", "property/value") == "light",
                "keyboard theme choice",
            )
            assert before == self.durable()
        for theme in ["light", "dark"]:
            self.select(theme)
            self.layout(theme + ("-setup" if setup else "-empty"))
            if setup:
                self.wait(lambda: self.get("#setup-pane", "displayed"), "real initial setup")
                self.colors(
                    theme,
                    [
                        ".setup-card",
                        '#setup-form [name="host"]',
                        "#setup-form select",
                        "#setup-submit",
                    ],
                )
                # Tools closes onto its visible trigger. Navigate natively back
                # to the sync summary; offline sync is correctly skipped.
                self.key("\ue004", shift=True)
                assert self.js("return document.activeElement.matches('.sync-details summary')")
                self.key("\ue007")
                assert self.get(".sync-details", "property/open")
                self.capture(f"theme-{theme}-setup-sync-open.png")
                self.key("\ue00c")
                assert not self.get(".sync-details", "property/open")
                assert self.js("return document.activeElement.matches('.sync-details summary')")
                self.key("\ue007")
                self.key("\ue004")
                assert self.js("return document.activeElement.matches('.sync-panel')")
                self.key("\ue00c")
                assert not self.get(".sync-details", "property/open")
                assert self.js(
                    "return document.activeElement.matches('.sync-details summary') && document.hasFocus()"
                )
                for letter in ["j", "k", "u", "/", "?"]:
                    self.key(letter)
                    assert self.js("return document.activeElement.matches('.sync-details summary')")
                assert not self.get("#shortcuts-dialog", "property/open")
                self.report.setdefault("setup_sync_escape", {})[theme] = {
                    "native_summary_and_panel_escape": True,
                    "focus_returned": True,
                    "mail_shortcuts_suppressed": True,
                }
                self.js("document.querySelector('#setup-pane').scrollTop=0")
                self.capture(f"theme-{theme}-setup.png")
                self.js("document.querySelector('#setup-submit').scrollIntoView({block:'end'})")
                self.capture(f"theme-{theme}-setup-submit.png")
            else:
                self.colors(
                    theme,
                    [
                        "#theme-select",
                        "#search-input",
                        "#search-form button",
                        ".brand-mark",
                        "#reader-empty",
                    ],
                )
                self.capture(f"theme-{theme}-empty.png")
                self.search("WebView")
                self.wait(
                    lambda: self.js("return document.querySelectorAll('.message-row').length") == 1,
                    "theme body search",
                )
                self.capture(f"theme-{theme}-search.png")
                self.search("NoMatchingProbeToken")
                self.wait(
                    lambda: self.js("return document.querySelectorAll('.message-row').length") == 0,
                    "theme empty search",
                )
                self.capture(f"theme-{theme}-search-empty.png")
                self.search("")
                self.wait(
                    lambda: self.js("return document.querySelectorAll('.message-row').length") == 2,
                    "theme clear search",
                )
                self.dialogs(theme)
                self.click(".sync-details summary")
                self.colors(theme, [".sync-panel"])
                self.capture(f"theme-{theme}-sync.png")
                self.click(".sync-details summary")
        if setup:
            self.report["theme_initial_setup"] = True
            return
        self.click(".message-row:last-child")
        self.wait(lambda: "Offline WebView body" in self.get("#reader-body"), "theme cached reader")
        self.wait(lambda: self.get("#seen-button", "enabled"), "theme reader ready")
        before = self.durable()
        self.js("document.querySelector('.reader-pane').scrollTop = 90")
        # Keep an unsubmitted query, selected row, nodes, content and scroll unchanged.
        self.js(
            "window.__themeReader = document.querySelector('#reader-body'); document.querySelector('#search-input').value='theme unsent query'"
        )
        state = self.js(
            "return {body:__themeReader.textContent, selected:document.querySelector('.selected').dataset.messageId, scroll:document.querySelector('.reader-pane').scrollTop}"
        )
        assert state["scroll"] > 0
        for theme in ["light", "dark", "system", "dark"]:
            self.select(theme)
            assert self.js("return __themeReader === document.querySelector('#reader-body')")
            assert self.get("#search-input", "property/value") == "theme unsent query"
            assert (
                self.js(
                    "return {body:__themeReader.textContent, selected:document.querySelector('.selected').dataset.messageId, scroll:document.querySelector('.reader-pane').scrollTop}"
                )
                == state
            )
        assert before == self.durable(), "theme switching must not append opened or change outbox"
        self.js(
            "document.querySelector('#search-input').value=''; document.querySelector('.reader-pane').scrollTop=0; delete window.__themeReader"
        )
        for theme in ["light", "dark"]:
            self.select(theme)
            self.colors(theme, ["#reader-body", ".message-row.selected", "#seen-button"])
            self.capture(f"theme-{theme}-reader.png")
            # Fault injection limited to this disposable WebView's storage API.
            self.js(
                "window.__themeSetItem=Storage.prototype.setItem; window.__themeSyncText=document.querySelector('#sync-state').textContent; Storage.prototype.setItem=function(){throw new Error('synthetic storage failure')}; document.querySelector('#sync-state').textContent='暂时无法连接，等待下一次同步尝试'"
            )
            try:
                self.select("dark" if theme == "light" else "light")
                self.select(theme)
                self.wait(lambda: "无法保存" in self.get("#theme-note"), "storage failure note")
                assert self.js("return document.activeElement.id") == "tools-button"
                self.js(
                    "window.__themeStatusObserver=new MutationObserver(()=>{const s=document.querySelector('#sync-state'); if(s.textContent!=='暂时无法连接，等待下一次同步尝试')s.textContent='暂时无法连接，等待下一次同步尝试'}); __themeStatusObserver.observe(document.querySelector('#sync-state'),{childList:true}); document.querySelector('#sync-state').textContent='暂时无法连接，等待下一次同步尝试'"
                )
                self.layout(theme + "-injected-storage-failure-long-status")
                assert (
                    self.report["theme_layouts"][-1]["syncText"]
                    == "暂时无法连接，等待下一次同步尝试"
                )
                self.colors(theme, ["#theme-note"])
                self.capture(f"theme-{theme}-storage-failure.png")
            finally:
                self.js(
                    "window.__themeStatusObserver?.disconnect(); delete window.__themeStatusObserver; Storage.prototype.setItem=window.__themeSetItem; document.querySelector('#sync-state').textContent=window.__themeSyncText; delete window.__themeSetItem; delete window.__themeSyncText"
                )
            self.select("system")
            self.select(theme)
            self.wait(
                lambda: self.get("#theme-note", "property/hidden"), "storage warning recovery"
            )
        assert before == self.durable()
        self.report.update(
            theme_keyboard=True,
            theme_preserves_reader_query_scroll=True,
            theme_no_extra_opened_or_operation=True,
            injected_storage_failure_recovery=True,
        )

    def reopened(self):
        self.wait(
            lambda: self.get("#theme-select", "property/value") == "dark",
            "persisted dark preference on reopen",
        )
        assert self.js("return document.documentElement.dataset.theme") == "dark"
        assert self.js("return localStorage.getItem('heed.theme.v1')") == "dark"
        self.capture("theme-dark-reopened.png")
        self.report["theme_real_close_reopen"] = True

    def recovery(self):
        before = self.get("#reader-body")
        for theme in ["light", "dark"]:
            self.select(theme)
            assert self.get("#core-recovery", "displayed")
            assert self.get("#core-restart", "enabled")
            assert self.get("#reader-body") == before
            self.layout(theme + "-core-recovery")
            self.colors(theme, ["#core-recovery"])
            self.capture(f"theme-{theme}-core-recovery.png")
        self.report["theme_during_core_loss"] = True
