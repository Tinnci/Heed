"""Synthetic loopback IMAP scenario for the packaged GUI harness."""

import imaplib
import importlib.util
import json
import sqlite3
import threading
import uuid
from contextlib import contextmanager
from pathlib import Path

PASSWORD = "heed-test-password"


class Mailbox:
    def __init__(self, port, name):
        self.port, self.name = port, name

    def connect(self):
        imap = imaplib.IMAP4("127.0.0.1", self.port, timeout=10)
        imap.login("heed", PASSWORD)
        return imap

    def append(self, subject, body):
        raw = (
            f"From: test@example.test\r\nTo: heed@localhost\r\nMessage-ID: <{uuid.uuid4()}@example.test>\r\n"
            f"Subject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
        ).encode()
        with self.connect() as imap:
            assert imap.append(self.name, None, None, raw)[0] == "OK"

    def seen(self):
        with self.connect() as imap:
            assert imap.select(self.name)[0] == "OK"
            status, data = imap.uid("fetch", "1", "(FLAGS)")
            assert status == "OK"
            return b"\\Seen" in b" ".join(item for item in data if isinstance(item, bytes))


@contextmanager
def local_mailbox(port):
    mailbox = Mailbox(port, f"heed-gui-{uuid.uuid4().hex}")
    with mailbox.connect() as imap:
        assert imap.create(mailbox.name)[0] == "OK"
    try:
        mailbox.append("Online GUI probe", "Fetched network body")
        yield mailbox
    finally:
        with mailbox.connect() as imap:
            assert imap.delete(mailbox.name)[0] == "OK"


def exercise_online(mailbox, get, click, wait_for, row_count, capture):
    wait_for(
        lambda: row_count() == 1 and "Online GUI probe" in get("#message-list"),
        "initial server sync",
    )
    wait_for(lambda: "上次同步成功" in get("#sync-state"), "online sync success")
    assert get("#sync-button", "enabled")
    click("#export-button")
    click("#backup-start")
    wait_for(lambda: "备份完成" in get("#backup-message"), "metadata snapshot")
    with sqlite3.connect(
        f"{Path(get('#backup-path', 'property/value')).as_uri()}?mode=ro", uri=True
    ) as connection:
        assert connection.execute(
            "SELECT body FROM mailbox_entries WHERE active = 1"
        ).fetchall() == [(None,)]
    click("#export-close")
    assert not mailbox.seen()
    click(".message-row")
    wait_for(lambda: "Fetched network body" in get("#reader-body"), "on-demand network body")
    wait_for(
        lambda: any(text in get(".message-row") for text in ["可离线阅读", "已缓存"]),
        "list cache badge after on-demand fetch",
    )
    wait_for(lambda: get("#seen-button", "enabled"), "online Seen enabled")
    assert not mailbox.seen(), "reading alone must not mutate remote flags"
    click("#seen-button")
    wait_for(lambda: "服务器已确认" in get("#operation-state"), "remote Seen confirmation in GUI")
    assert mailbox.seen(), "server flags must independently confirm Seen"
    capture("online-reader.png")
    mailbox.append("New arrival probe", "New arrival body")
    click("#sync-button")
    wait_for(
        lambda: row_count() == 2 and "New arrival probe" in get("#message-list"),
        "new arrival after sync request",
    )
    click("#export-button")
    click("#backup-start")
    wait_for(lambda: "备份完成" in get("#backup-message"), "confirmed operation snapshot")
    with sqlite3.connect(
        f"{Path(get('#backup-path', 'property/value')).as_uri()}?mode=ro", uri=True
    ) as connection:
        assert connection.execute(
            "SELECT desired_state, status FROM operation_outbox"
        ).fetchall() == [("seen", "remote_confirmed")]
        assert (
            "Fetched network body"
            in connection.execute(
                "SELECT body FROM mailbox_entries WHERE subject = 'Online GUI probe'"
            ).fetchone()[0]
        )
    click("#export-start")
    wait_for(lambda: "已导出" in get("#export-message"), "online event export")
    events = [
        json.loads(line)
        for line in Path(get("#export-path", "property/value")).read_text().splitlines()
    ]
    assert any(event["kind"] == "opened" for event in events)
    capture("online-maintenance.png")
    return {
        "packaged_gui": True,
        "loopback_imap": True,
        "metadata_then_body_fetch": True,
        "remote_seen_confirmed": True,
        "new_arrival": True,
        "opened_event": True,
        "real_account": False,
        "system_keyring_authentication": False,
    }


@contextmanager
def network_proxy(port):
    # Reuse the real FETCH-boundary injector used by the core recovery suite.
    spec = importlib.util.spec_from_file_location(
        "sync_recovery", Path(__file__).with_name("test-sync-recovery.py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    proxy = module.Proxy(port)
    worker = threading.Thread(target=proxy.serve_forever, daemon=True)
    worker.start()
    try:
        yield proxy
    finally:
        proxy.fault = None
        proxy.release.set()
        proxy.shutdown()
        proxy.server_close()
        worker.join(timeout=5)
        assert not worker.is_alive()


def exercise_network_recovery(mailbox, proxy, get, click, wait_for, row_count, capture):
    # Normal online scenario leaves maintenance open and the original body selected.
    def operations():
        previous = get("#backup-path", "property/value")
        click("#backup-start")
        wait_for(
            lambda: (
                "备份完成" in get("#backup-message")
                and get("#backup-path", "property/value") != previous
            ),
            "network recovery snapshot",
        )
        with sqlite3.connect(
            f"{Path(get('#backup-path', 'property/value')).as_uri()}?mode=ro", uri=True
        ) as connection:
            assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            return connection.execute("SELECT * FROM operation_outbox ORDER BY id").fetchall()

    original = operations()
    click("#export-close")
    proxy.arm("drop_persistent")
    wait_for(proxy.hit.is_set, "real FETCH disconnect")
    wait_for(lambda: "同步失败 · 已安排重试" in get("#sync-state"), "visible network retry")
    mailbox.append("After network recovery", "Recovery arrival body")
    assert "Fetched network body" in get("#reader-body")
    assert get("#search-input", "enabled")
    assert get("#export-button", "enabled")
    assert get("#core-recovery", "property/hidden")
    assert row_count() == 2, "failed FETCH must not publish the new arrival"
    capture("network-disconnected.png")
    proxy.fault = None
    # No button/relaunch: let the scheduled retry restore synchronization.
    wait_for(
        lambda: row_count() == 3 and "After network recovery" in get("#message-list"),
        "automatic network recovery",
    )
    wait_for(lambda: "上次同步成功" in get("#sync-state"), "recovered sync success")
    assert "Fetched network body" in get("#reader-body")
    assert mailbox.seen()
    capture("network-recovered.png")
    click("#export-button")
    assert operations() == original, (
        "network recovery must preserve the complete confirmed operation"
    )
    return {
        "fetch_disconnect_retry": True,
        "cached_body_during_disconnect": True,
        "automatic_network_recovery": True,
        "unchanged_confirmed_operation": True,
    }


def exercise_wrong_password(
    mailbox,
    get,
    click,
    wait_for,
    row_count,
    capture,
    save_password,
    database_rows,
    config,
    search,
    theme_probe,
):
    # Normal online scenario leaves two cached entries, one fetched body and a confirmed Seen.
    original_config = config.read_bytes()
    original_operations = database_rows("SELECT * FROM operation_outbox ORDER BY id")
    entries_query = "SELECT id, mailbox_id, uidvalidity, uid, internal_date, sender, subject, body, flags, active FROM mailbox_entries ORDER BY id"
    original_entries = database_rows(entries_query)
    original_events = [
        json.loads(line)
        for line in Path(get("#export-path", "property/value")).read_text().splitlines()
    ]
    click("#export-close")

    def authentication_failed():
        wait_for(
            lambda: (
                database_rows("SELECT phase, error_code FROM sync_status")
                == [("error", "imap_login_rejected")]
            ),
            "actual wrong-password relaunch records failed sync",
        )

    save_password("heed-deliberately-wrong-password", authentication_failed)
    wait_for(lambda: "同步失败 · 已安排重试" in get("#sync-state"), "wrong password visible retry")
    assert row_count() == 2
    assert get("#core-recovery", "property/hidden")
    assert get("#password-button", "enabled")
    search("Fetched network body")
    wait_for(lambda: row_count() == 1, "body search with rejected credentials")
    click(".message-row")
    wait_for(
        lambda: (
            "Fetched network body" in get("#reader-body")
            and "服务器已确认" in get("#operation-state")
        ),
        "cached read and prior operation after bad password",
    )
    click(".sync-details summary")
    assert get("#sync-error") == "imap_login_rejected"
    assert "服务器拒绝登录" in get("#sync-guidance")
    assert "密码一定错误" in get("#sync-guidance")
    assert "更新登录密码" in get("#sync-guidance")
    capture("wrong-password-cached-reader.png")
    for theme in ["light", "dark"]:
        theme_probe.select(theme)
        theme_probe.layout("login-refused-" + theme)
        theme_probe.colors(theme, ["#sync-guidance", "#sync-error"])
        assert "服务器拒绝登录" in get("#sync-guidance")
        assert theme_probe.js(
            "const e=document.querySelector('#sync-guidance');const r=e.getBoundingClientRect();return r.left>=0 && r.right<=innerWidth && e.scrollWidth<=e.clientWidth && r.bottom<=innerHeight"
        )
        capture("login-refused-" + theme + ".png")
    click(".sync-details summary")
    assert database_rows(entries_query) == original_entries
    assert database_rows("SELECT * FROM operation_outbox ORDER BY id") == original_operations
    mailbox.append("After password correction", "Credential correction body")

    def corrected_sync():
        wait_for(
            lambda: (
                database_rows(
                    "SELECT count(*) FROM mailbox_entries WHERE active = 1 AND subject = 'After password correction'"
                )
                == [(1,)]
            ),
            "actual corrected-password relaunch fetches new arrival",
        )

    save_password(PASSWORD, corrected_sync)
    wait_for(
        lambda: row_count() == 3 and "上次同步成功" in get("#sync-state"),
        "corrected credentials GUI success",
    )
    assert get("#sync-error") == "无当前错误"
    assert "拒绝登录" not in get("#sync-guidance")
    assert config.read_bytes() == original_config
    search("Fetched network body")
    wait_for(lambda: row_count() == 1, "recovered cached search")
    click(".message-row")
    wait_for(lambda: "Fetched network body" in get("#reader-body"), "recovered cached reader")
    assert mailbox.seen()
    capture("password-corrected-reader.png")
    click(".sync-details summary")
    for theme in ["light", "dark"]:
        theme_probe.select(theme)
        theme_probe.layout("login-recovered-" + theme)
        theme_probe.colors(theme, ["#sync-guidance", "#sync-error"])
        assert get("#sync-error") == "无当前错误" and "拒绝登录" not in get("#sync-guidance")
        capture("login-recovered-" + theme + ".png")
    click(".sync-details summary")
    assert all(entry in database_rows(entries_query) for entry in original_entries)
    click("#export-button")
    click("#backup-start")
    wait_for(lambda: "备份完成" in get("#backup-message"), "credential recovery backup")
    with sqlite3.connect(
        f"{Path(get('#backup-path', 'property/value')).as_uri()}?mode=ro", uri=True
    ) as connection:
        assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert (
            connection.execute("SELECT * FROM operation_outbox ORDER BY id").fetchall()
            == original_operations
        )
    click("#export-start")
    wait_for(lambda: "已导出" in get("#export-message"), "credential recovery export")
    events = [
        json.loads(line)
        for line in Path(get("#export-path", "property/value")).read_text().splitlines()
    ]
    assert all(event in events for event in original_events)
    return {
        "wrong_password_retry_visible": True,
        "cached_read_with_bad_password": True,
        "actual_corrected_relaunch_synced": True,
        "credential_change_preserves_operations_and_events": True,
        "login_guidance_cleared": True,
        **theme_probe.report,
    }
