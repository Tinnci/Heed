"""Shared native GUI input actions and read-only acceptance measurements."""

import sqlite3


def pointer_actions(request, session, element):
    def pointer(selector=None, down=False, up=False):
        actions = [
            {
                "type": "pointerMove",
                "duration": 0,
                "origin": {"element-6066-11e4-a52e-4f735466cecf": element(selector)}
                if selector
                else "viewport",
                "x": 0,
                "y": 0,
            }
        ]
        if down:
            actions.append({"type": "pointerDown", "button": 0})
        if up:
            actions.append({"type": "pointerUp", "button": 0})
        request(
            "POST",
            f"/session/{session}/actions",
            {
                "actions": [
                    {
                        "type": "pointer",
                        "id": "mouse",
                        "parameters": {"pointerType": "mouse"},
                        "actions": actions,
                    }
                ]
            },
        )

    return pointer


def key_actions(request, session):
    def key(value):
        request(
            "POST",
            f"/session/{session}/actions",
            {
                "actions": [
                    {
                        "type": "key",
                        "id": "keyboard",
                        "actions": [
                            {"type": "keyDown", "value": value},
                            {"type": "keyUp", "value": value},
                        ],
                    }
                ]
            },
        )

    return key


def reach_control(js, key, selector):
    draft = js("return document.querySelector('#search-input').value")
    # Slash is a navigation shortcut only outside editable controls.
    if js("return document.activeElement.id") != "search-input":
        key("slash")
    key("Tab")
    key("shift+Tab")
    for _ in range(160):
        if js("return document.activeElement.id") == selector[1:]:
            assert js("return document.querySelector('#search-input').value") == draft, (
                "focus navigation altered draft"
            )
            return
        key("shift+Tab")
    raise AssertionError("native keyboard did not reach " + selector)


def durable_counts(database):
    with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
        return {
            "opened": db.execute(
                "SELECT count(*) FROM interaction_events WHERE kind='opened'"
            ).fetchone()[0],
            "operations": db.execute("SELECT count(*) FROM operation_outbox").fetchone()[0],
        }
