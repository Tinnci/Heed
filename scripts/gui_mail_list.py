"""Packaged React mail-list acceptance; real RPC, disposable synthetic profile."""

import json
import sqlite3
from pathlib import Path

from component_contrast import contrast
from gui_actions import pointer_actions
from gui_theme import ThemeProbe


def seed_entries():
    entries = [
        {
            "uid": uid,
            "internal_date": 1700000000 + uid,
            "sender": "很长的合成发件人 " * 12
            if uid == 124
            else "build-report@example.test"
            if uid == 123
            else f"sender{uid}@example.test",
            "subject": '<img src="https://example.invalid/pixel"> 合成邮件'
            if uid == 125
            else f"合成邮件 {uid} " + "长主题 " * 15,
            "body": None
            if uid == 125
            else f"Cached body {uid} uniquelistprobe{uid}"
            + (' daily-release Agent "quoted" OR release notes' if uid == 123 else ""),
            "flags": ["\\Seen"] if uid % 2 == 0 else [],
        }
        for uid in range(1, 126)
    ]
    for row in entries:
        if row["uid"] == 124:
            row["body"] += "\n这是一封中文邮件，检查中文正文与 English 混排。" * 40
        elif row["uid"] == 122:
            row.update(
                subject="UnbrokenSubject" * 60,
                sender="UnbrokenSender" * 60,
                body="UnbrokenBody" * 200 + "\nCached body 122 uniquelistprobe122",
            )
        elif row["uid"] == 121:
            row["subject"] = "普通合成邮件"
    return entries


def exercise(request, session, get, click, element, wait_for, capture, database):
    def js(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    def key(value, shift=False):
        actions = [{"type": "keyDown", "value": "\ue008"}] if shift else []
        actions += [{"type": "keyDown", "value": value}, {"type": "keyUp", "value": value}]
        if shift:
            actions.append({"type": "keyUp", "value": "\ue008"})
        request(
            "POST",
            f"/session/{session}/actions",
            {"actions": [{"type": "key", "id": "keyboard", "actions": actions}]},
        )

    def type_text(text):
        request(
            "POST", f"/session/{session}/element/{element('#search-input')}/value", {"text": text}
        )

    def events():
        with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
            return db.execute(
                "SELECT entry_id,kind FROM interaction_events ORDER BY sequence"
            ).fetchall()

    def count():
        return js("return document.querySelectorAll('.message-row').length")

    wait_for(lambda: count() == 100 and "离线" in get("#sync-state"), "first real 100-row page")
    assert get("#message-count") == "100+ 封"
    assert get("#more-button", "displayed")
    assert js("return document.querySelector('#search-input').dataset.slot") == "input"
    assert js(
        "return [...document.querySelectorAll('.message-row')].every(e=>e.dataset.slot==='button')"
    )
    ids = js("return [...document.querySelectorAll('.message-row')].map(e=>e.dataset.messageId)")
    assert len(set(ids)) == 100
    assert "未缓存" in get(".message-row:first-child")
    assert any(text in get(".message-row:nth-child(2)") for text in ["可离线阅读", "已缓存"])
    assert "未读" in get(".message-row:first-child", "attribute/aria-label")
    assert "已读" in get(".message-row:nth-child(2)", "attribute/aria-label")
    assert '<img src="https://example.invalid/pixel">' in get(
        ".message-row:first-child .row-subject"
    )
    assert js("return document.querySelectorAll('#message-list img').length") == 0
    assert get(".message-row:first-child time", "attribute/datetime")
    assert "2023" in get(".message-row:first-child time", "attribute/title")
    click("#shortcuts-button")
    key("\ue00c")
    key("j")
    key("j")
    assert js("return document.activeElement.dataset.messageId") == ids[1]
    try:
        wait_for(lambda: any(kind == "shown" for _, kind in events()), "visible rows record shown")
    except Exception:
        print(
            json.dumps(
                js("""return {visible:document.visibilityState,focused:document.hasFocus(),active:document.activeElement.dataset.messageId || document.activeElement.id,
          rows:[...document.querySelectorAll('.message-row')].slice(0,2).map(e=>e.getBoundingClientRect().toJSON())};""")
            )
        )
        print(
            json.dumps(
                request(
                    "POST",
                    f"/session/{session}/execute/async",
                    {
                        "script": """const done=arguments[arguments.length-1];
          const observer=new IntersectionObserver(entries=>{done(entries.map(e=>({ratio:e.intersectionRatio,rect:e.intersectionRect.toJSON()})));observer.disconnect();});
          [...document.querySelectorAll('.message-row')].slice(0,2).forEach(e=>observer.observe(e));""",
                        "args": [],
                    },
                )
            )
        )
        raise
    initial_events = events()
    assert not any(kind == "opened" for _, kind in initial_events)
    assert ids[-1] not in [entry for entry, _ in initial_events], (
        "offscreen rows must not log shown"
    )
    js(
        "window.__firstRow=document.querySelector('.message-row'); window.__secondRow=document.activeElement; window.__list=document.querySelector('#message-list')"
    )
    key("\ue007")
    wait_for(
        lambda: (
            js("return document.activeElement.id") == "reader-body"
            and "Cached body 124" in get("#reader-body")
        ),
        "native Enter read",
    )
    assert js(
        "return __firstRow===document.querySelector('.message-row') && __secondRow===document.querySelector('.message-row:nth-child(2)') && __list===document.querySelector('#message-list')"
    )
    assert get(".message-row:nth-child(2)", "attribute/aria-current") == "true"
    wait_for(lambda: get("#seen-button", "enabled"), "seen action ready")
    key("u")
    wait_for(lambda: "已在本地保存" in get("#operation-state"), "one durable unseen operation")
    assert not get("#seen-button", "enabled")
    assert js(
        "return __secondRow===document.querySelector('.message-row:nth-child(2)') && __secondRow.classList.contains('unread')"
    )
    assert [entry for entry, kind in events() if kind == "opened"] == [ids[1]]
    key("\ue00c")
    assert js("return document.activeElement===__secondRow")

    theme = ThemeProbe(request, lambda: session, get, click, wait_for, capture, database)
    for appearance in ["light", "dark"]:
        theme.select(appearance)
        theme.layout("mail-list-" + appearance)
        theme.colors(
            appearance,
            [
                "#search-input",
                "#search-form button",
                "#message-count",
                "#mailbox-label",
                ".mail-list-description",
                "#search-scope",
                ".message-row",
                ".row-top time",
                ".message-row.selected",
                ".message-row.selected .row-meta",
                ".row-meta [data-slot=badge]",
            ],
        )
        geometry = js("""const list=document.querySelector('#message-list'), pane=document.querySelector('.list-pane');
          list.scrollTop=0;
          return {listWidth:list.clientWidth,listScrollWidth:list.scrollWidth,listHeight:list.clientHeight,
          viewport:{width:innerWidth,height:innerHeight},list:list.getBoundingClientRect().toJSON(),
          rows:[...list.querySelectorAll('.message-row')].slice(0,2).map(e=>e.getBoundingClientRect().toJSON()),
          paneRight:pane.getBoundingClientRect().right,readerLeft:document.querySelector('.reader-pane').getBoundingClientRect().left};""")
        assert geometry["listWidth"] == geometry["listScrollWidth"], geometry
        assert len(geometry["rows"]) == 2 and all(
            row["top"] >= geometry["list"]["top"] and row["bottom"] <= geometry["list"]["bottom"]
            for row in geometry["rows"]
        ), geometry
        assert geometry["paneRight"] <= geometry["readerLeft"], geometry
        theme.report.setdefault("complete_row_geometry", {})[appearance] = geometry
        states = []

        pointer = pointer_actions(request, session, element)

        for selector in [
            "#search-input",
            "#search-form button",
            "#more-button",
            "#shortcuts-button",
            ".message-row:first-child",
            ".message-row.selected",
            "#message-count",
            ".row-meta [data-slot=badge]",
        ]:
            js("document.activeElement.blur()")
            pointer()
            states.append({"state": "normal", **contrast(js, selector)})
            pointer(selector)
            states.append({"state": "hover", **contrast(js, selector)})
            if js(f"return document.querySelector({json.dumps(selector)}).matches('button,input')"):
                pointer(selector, down=True)
                try:
                    states.append({"state": "active", **contrast(js, selector)})
                finally:
                    pointer(up=True)  # Release away from controls; no business click.
                js(f"document.querySelector({json.dumps(selector)}).focus({{preventScroll:true}})")
                states.append({"state": "focus-only", **contrast(js, selector, focus=True)})
            if selector == "#search-input":
                states.append(
                    {"state": "placeholder", **contrast(js, selector, pseudo="::placeholder")}
                )
        theme.report.setdefault("actual_list_states", {})[appearance] = states
        js("document.activeElement.blur(); __list.scrollTop=0")
        capture(f"mail-list-{appearance}.png")

    # Pagination must append one page, retaining keyed nodes and current reading.
    js("__list.scrollTop=300; window.__listScroll=__list.scrollTop")
    click("#more-button")
    wait_for(lambda: count() == 125, "real next_cursor page")
    assert get("#message-count") == "125 封" and not get("#more-button", "displayed")
    assert (
        js(
            "return new Set([...document.querySelectorAll('.message-row')].map(e=>e.dataset.messageId)).size"
        )
        == 125
    )
    assert js(
        "return __firstRow===document.querySelector('.message-row') && __secondRow===document.querySelector('.message-row:nth-child(2)') && __list.scrollTop===__listScroll"
    )
    assert "Cached body 124" in get("#reader-body")

    key("/")
    type_text("uniquelistprobe125missing")
    key("\ue007")
    wait_for(lambda: count() == 0 and "没有找到匹配" in get("#list-message"), "empty search")
    assert js("return document.activeElement.id") == "search-input"
    assert "搜索结果" in get(".mail-list-title")
    key("\ue00c")
    wait_for(
        lambda: count() == 100 and get("#search-input", "property/value") == "",
        "Escape clears React draft and search",
    )
    key("/")
    type_text("uniquelistprobe124")
    key("\ue007")
    wait_for(lambda: count() == 1, "cached body search")
    assert js("return document.querySelector('.message-row').dataset.messageId") == ids[1]
    assert not get("#more-button", "displayed")
    for query_text in [
        "build-report@example.test",
        "daily-release",
        'Agent "quoted"',
        "OR",
        "release notes",
    ]:
        key("\ue00c")
        wait_for(lambda: count() == 100, "restore before literal search")
        key("/")
        type_text(query_text)
        key("\ue007")
        wait_for(
            lambda: (
                count() == 1
                and js("return document.querySelector('.message-row').dataset.messageId") == ids[2]
            ),
            "ordinary text search " + query_text,
        )
        assert get("#search-input", "property/value") == query_text
        assert get("#banner", "property/hidden"), "ordinary punctuation must not raise an FTS error"
    # A genuine GUI-boundary failure still preserves the prior successful result.
    request("POST", f"/session/{session}/element/{element('#search-input')}/clear", {})
    type_text("x" * 255)
    key("\ue007")
    wait_for(lambda: "搜索内容过长" in get("#list-message"), "length failure is visible")
    assert count() == 1 and "release notes" in get(".mail-list-description")
    assert "上次结果" in get("#list-message") and get("#search-input", "enabled")
    capture("mail-list-search-error.png")
    key("\ue00c")
    wait_for(lambda: count() == 100, "restore after punctuation queries")
    key("/")
    type_text("uniquelistprobe124")
    key("\ue007")
    wait_for(lambda: count() == 1, "return to cached body search")
    # Composition guards use real DOM events; this is labelled synthetic IME input,
    # not evidence of a specific OS input method.
    before = [entry for entry, kind in events() if kind == "opened"]
    assert js("""return ['j','k','u','/','?','Escape'].every(key=>{
      const e=new KeyboardEvent('keydown',{key,bubbles:true,cancelable:true,isComposing:true});
      document.querySelector('#search-input').dispatchEvent(e); return !e.defaultPrevented;
    })""")
    assert get("#search-input", "property/value") == "uniquelistprobe124"
    assert before == [entry for entry, kind in events() if kind == "opened"]
    key("\ue00c")
    wait_for(lambda: count() == 100, "return to complete time view")
    key("/")
    type_text("未提交草稿")
    # Reading updates list state, but must not reset a draft owned by the form.
    click(".message-row:first-child")
    wait_for(lambda: "正文尚未缓存" in get("#reader-body"), "uncached offline explanation")
    assert get("#search-input", "property/value") == "未提交草稿"
    assert "未缓存" in get(".message-row:first-child")
    key("/")
    key("\ue00c")
    wait_for(lambda: get("#search-input", "property/value") == "", "clear unsent draft")
    key("/")
    key("\ue004")
    assert js("return document.activeElement.type") == "submit"
    key("\ue004", shift=True)
    assert js("return document.activeElement.id") == "search-input"
    assert js("return getComputedStyle(document.activeElement).outlineStyle") == "solid"

    click("#export-button")
    click("#backup-start")
    wait_for(lambda: "备份完成" in get("#backup-message"), "list backup")
    with sqlite3.connect(
        f"{Path(get('#backup-path', 'property/value')).as_uri()}?mode=ro", uri=True
    ) as db:
        assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert db.execute(
            "SELECT entry_id,desired_state,status FROM operation_outbox"
        ).fetchall() == [(ids[1], "unseen", "pending")]
    click("#export-start")
    wait_for(lambda: "已导出" in get("#export-message"), "list event export")
    exported = [
        json.loads(line)
        for line in Path(get("#export-path", "property/value")).read_text().splitlines()
    ]
    assert [event["entry_id"] for event in exported if event["kind"] == "opened"] == [
        ids[1],
        ids[0],
    ]
    shown = [event["entry_id"] for event in exported if event["kind"] == "shown"]
    assert shown and len(shown) == len(set(shown)), (
        "rerenders must not duplicate shown in a session"
    )
    key("\ue00c")
    return {
        "react_list": True,
        "real_rpc_pagination_125": True,
        "keyed_nodes_and_scroll_retained": True,
        "native_keyboard_search_seen": True,
        "draft_retained_on_read": True,
        "synthetic_ime_guard": True,
        "offscreen_not_shown": True,
        "shown_unique_count": len(shown),
        "opened_exact": [ids[1], ids[0]],
        "backup_pending_verified": True,
        "plain_text_untrusted_subject": True,
        "ordinary_text_queries": [
            "build-report@example.test",
            "daily-release",
            'Agent "quoted"',
            "OR",
            "release notes",
        ],
        **theme.report,
        "real_account": False,
    }
