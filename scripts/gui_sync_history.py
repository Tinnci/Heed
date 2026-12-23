"""Persisted synthetic sync history in the real offline packaged WebView."""

import sqlite3

from gui_theme import ThemeProbe


def seed_sync_history(database):
    # Called only for the harness-created DB, before any app/core owns it.
    with sqlite3.connect(database) as db:
        db.execute("""INSERT INTO sync_status(account_id, mailbox, phase, last_started_at,
                   last_success_at, last_error_at, error_code, next_attempt_at)
                   VALUES ('gui-test', 'INBOX', 'error', 1700000200, 1700000100,
                           1700000201, 'imap_login_rejected', 1700000211)""")


class SyncHistoryProbe(ThemeProbe):
    def persisted(self):
        with sqlite3.connect(f"{self.database.as_uri()}?mode=ro", uri=True) as db:
            return db.execute("SELECT * FROM sync_status").fetchall()

    def assert_history(self):
        self.wait(lambda: self.get("#sync-error-label") == "历史错误代码", "offline history label")
        assert self.get("#sync-error") == "imap_login_rejected"
        assert "仅为历史记录，不代表当前连接状态" in self.get("#sync-guidance")
        assert self.get("#sync-next") == "离线，未运行后台同步"
        assert "已安排重试" not in self.get("#sync-state")
        assert "服务器拒绝登录" not in self.get("#sync-guidance")
        assert not self.get("#sync-button", "enabled")

    def exercise(self):
        self.original_status = self.persisted()
        before = self.durable()
        for theme in ["light", "dark"]:
            self.select(theme)
            self.click(".sync-details summary")
            self.assert_history()
            self.layout("offline-history-" + theme)
            self.colors(theme, ["#sync-error-label", "#sync-error", "#sync-guidance"])
            bounds = self.js("""const e=document.querySelector('.sync-panel'), r=e.getBoundingClientRect();
              return {left:r.left, right:r.right, bottom:r.bottom, width:innerWidth, height:innerHeight,
                      fits:e.scrollWidth<=e.clientWidth && e.scrollHeight<=e.clientHeight};""")
            assert bounds["left"] >= 0 and bounds["right"] <= bounds["width"]
            assert bounds["bottom"] <= bounds["height"] and bounds["fits"], bounds
            self.capture("offline-history-" + theme + ".png")
            self.click(".sync-details summary")
        assert self.persisted() == self.original_status
        assert self.durable() == before
        self.report["offline_history_keeps_raw_code_and_persisted_state"] = True

    def reopened(self):
        self.assert_history()
        assert self.persisted() == self.original_status
        self.report["offline_history_survives_restart"] = True

    def disconnected(self):
        self.wait(
            lambda: self.get("#sync-error") == "无法取得当前状态",
            "core loss clears historical detail",
        )
        assert self.get("#sync-error-label") == "错误代码"
        assert "历史记录" not in self.get("#sync-guidance")
        assert "本地邮件服务已断开" in self.get("#sync-guidance")
        self.click(".sync-details summary")
        self.capture("offline-history-core-disconnected.png")
        self.click(".sync-details summary")
        self.report["core_loss_clears_history_label"] = True
