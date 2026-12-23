"""Native WebDriver keyboard acceptance on a disposable offline profile."""

import json
import sqlite3
from pathlib import Path

from gui_actions import key_actions


def exercise_keyboard(request, session, get, click, element, wait_for, capture):
    def evaluate(script):
        return request("POST", f"/session/{session}/execute/sync", {"script": script, "args": []})

    key = key_actions(request, session)

    def type_text(selector, value):
        request("POST", f"/session/{session}/element/{element(selector)}/value", {"text": value})

    def focused():
        return evaluate(
            "return document.activeElement.dataset.messageId || document.activeElement.id"
        )

    def exported_events():
        click("#export-button")
        click("#export-start")
        wait_for(lambda: "已导出" in get("#export-message"), "keyboard event export")
        events = [
            json.loads(line)
            for line in Path(get("#export-path", "property/value")).read_text().splitlines()
        ]
        key("\ue00c")
        return events

    wait_for(lambda: "离线" in get("#sync-state"), "keyboard offline profile")
    wait_for(
        lambda: evaluate("return document.querySelectorAll('.message-row').length") == 2,
        "keyboard two rows",
    )
    ids = evaluate(
        "return [...document.querySelectorAll('.message-row')].map(row => row.dataset.messageId)"
    )
    key("?")
    wait_for(lambda: get("#shortcuts-dialog", "property/open"), "question mark opens help")
    assert focused() == "shortcuts-close"
    assert evaluate(
        "return [...document.querySelectorAll('#shortcuts-list dt')].map(e => e.textContent)"
    ) == ["j", "k", "Enter", "u", "/", "Escape", "?"]
    for value in ["j", "k", "u", "/", "?"]:
        key(value)
        assert focused() == "shortcuts-close"
    key("\ue004")
    capture("keyboard-help.png")
    key("\ue00c")
    assert not get("#shortcuts-dialog", "property/open")
    key("j")
    assert focused() == ids[0]
    key("k")
    assert focused() == ids[0]
    key("j")
    key("j")
    assert focused() == ids[1]
    capture("keyboard-list-focus.png")
    assert get("#reader", "property/hidden")
    assert not [event for event in exported_events() if event["kind"] == "opened"]

    key("j")  # No selection: first message is initially Seen.
    assert focused() == ids[0]
    key("\ue007")
    wait_for(
        lambda: focused() == "reader-body" and "Different cached content" in get("#reader-body"),
        "Enter focuses cached body",
    )
    wait_for(lambda: get("#seen-button", "enabled"), "first operation ready")
    assert get("#seen-button") == "标为未读"
    before_scroll = evaluate("return document.querySelector('.reader-pane').scrollTop")
    key("\ue00f")  # PageDown uses native scrolling in the focused reader.
    wait_for(
        lambda: evaluate("return document.querySelector('.reader-pane').scrollTop") > before_scroll,
        "keyboard body scrolling",
    )
    key("\ue00e")
    key("j")  # Another row's focus must not alter the reading message.
    assert focused() == ids[1]
    key("u")
    assert get("#seen-button", "enabled") and get("#seen-button") == "标为未读"
    key("\ue007")
    wait_for(
        lambda: focused() == "reader-body" and "Offline WebView body" in get("#reader-body"),
        "second keyboard read",
    )
    wait_for(lambda: get("#seen-button", "enabled"), "second operation ready")
    key("u")  # Already unread: no accidental Seen toggle.
    assert get("#seen-button", "enabled") and get("#seen-button") == "标为已读"
    key("k")
    key("\ue007")
    wait_for(
        lambda: focused() == "reader-body" and "Different cached content" in get("#reader-body"),
        "return to first message",
    )
    wait_for(lambda: get("#seen-button", "enabled"), "unread ready")
    key("u")
    key("u")
    wait_for(lambda: "已在本地保存" in get("#operation-state"), "unread persisted")
    assert not get("#seen-button", "enabled")
    key("\ue011")  # Home returns to the header/status for visual review.
    wait_for(
        lambda: evaluate("return document.querySelector('.reader-pane').scrollTop") == 0,
        "keyboard reader Home",
    )
    capture("keyboard-unread.png")
    key("\ue00c")
    assert focused() == ids[0]
    key("?")
    wait_for(lambda: get("#shortcuts-dialog", "property/open"), "help from list")
    key("\ue00c")
    assert focused() == ids[0]

    key("/")
    assert focused() == "search-input"
    type_text("#search-input", "jku/?")
    assert get("#search-input", "property/value") == "jku/?"
    assert not get("#shortcuts-dialog", "property/open")
    key("\ue00c")
    wait_for(lambda: get("#search-input", "property/value") == "", "Escape clears input")
    key("/")
    type_text("#search-input", "WebView")
    key("\ue007")
    wait_for(
        lambda: evaluate("return document.querySelectorAll('.message-row').length") == 1,
        "keyboard body search",
    )
    assert focused() == "search-input", "refresh must not steal input focus"
    key("\ue00c")
    wait_for(
        lambda: evaluate("return document.querySelectorAll('.message-row').length") == 2,
        "Escape restores list",
    )

    click("#password-button")
    type_text("#replacement-password", "jku/?")
    assert get("#replacement-password", "property/value") == "jku/?"
    assert not get("#shortcuts-dialog", "property/open")
    key("\ue00c")
    wait_for(lambda: not get("#password-dialog", "property/open"), "native password Escape")
    assert get("#replacement-password", "property/value") == ""
    events = exported_events()
    opened = [event for event in events if event["kind"] == "opened"]
    assert [event["entry_id"] for event in opened] == [ids[0], ids[1], ids[0]], (
        "only Enter reads log opened"
    )
    click("#export-button")
    for value in ["j", "k", "u", "/", "?"]:
        key(value)
        assert focused() == "export-close"
    click("#backup-start")
    wait_for(lambda: "备份完成" in get("#backup-message"), "keyboard backup")
    backup = Path(get("#backup-path", "property/value"))
    with sqlite3.connect(f"{backup.as_uri()}?mode=ro", uri=True) as connection:
        assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert connection.execute(
            "SELECT entry_id,desired_state,status FROM operation_outbox"
        ).fetchall() == [(ids[0], "unseen", "pending")]
    key("\ue00c")
    layout = evaluate("return {width:innerWidth,scrollWidth:document.documentElement.scrollWidth}")
    assert layout["width"] == layout["scrollWidth"]
    return {
        "keyboard_navigation": True,
        "keyboard_read_search_unread": True,
        "navigation_does_not_log_opened": True,
        "single_unseen_pending": True,
        "native_enter_focus_survives_redraw": True,
        "input_and_modal_shortcuts_suppressed": True,
        "help_escape_restores_focus": True,
        "keyboard_body_scroll": True,
        "layout": layout,
        "real_account": False,
    }
