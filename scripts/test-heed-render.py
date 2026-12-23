#!/usr/bin/env python3
"""Tests for Heed P0 raw MIME HTML/CID rendering, fidelity metrics, and storage quota stats."""

from __future__ import annotations

import sqlite3
import tempfile
import unittest
from email.message import EmailMessage
from pathlib import Path

import heed_render


def _build_rich_eml() -> bytes:
    msg = EmailMessage()
    msg["Subject"] = "【DEMO-PROJECT】Daily Report_20261222"
    msg["From"] = "alice@example.test"
    msg["To"] = "bob@example.test"
    msg.set_content("plain fallback")
    msg.add_alternative(
        """
        <html>
          <head><style>body { font-size: 13px; }</style></head>
          <body>
            <script>alert('xss')</script>
            <svg onload="alert(1)"></svg>
            <table border="1">
              <tr>
                <th style="background:#eef3fb;color:#1a2d4d;">阶段</th>
                <th style="border:1px solid #d9d9d9;">时间</th>
              </tr>
              <tr>
                <td onclick="evil()">MP</td>
                <td>2027/01/22</td>
              </tr>
            </table>
            <img src="cid:chart1" />
            <a href="javascript:alert(2)">bad</a>
            <a href="https://example.invalid">ok</a>
          </body>
        </html>
        """,
        subtype="html",
    )
    png_stub = b"\x89PNG\r\n\x1a\n" + b"\x00" * 32
    msg.get_payload()[1].add_related(
        png_stub, maintype="image", subtype="png", cid="<chart1>"
    )
    return msg.as_bytes()


class HeedRenderTests(unittest.TestCase):
    def test_mime_html_cid_inlining_and_fidelity(self) -> None:
        doc, fidelity = heed_render.render_mime_document(_build_rich_eml(), width=960)
        self.assertEqual(fidelity["body_source"], "mime-html")
        self.assertEqual(fidelity["table_count"], 1)
        self.assertEqual(fidelity["styled_cell_count"], 2)
        self.assertEqual(fidelity["inline_image_count"], 1)
        self.assertEqual(fidelity["cid_total"], 1)
        self.assertEqual(fidelity["cid_resolved"], 1)
        self.assertEqual(fidelity["cid_resolution_rate"], 1.0)
        self.assertIn("data:image/png;base64,", doc)
        for bad in ("<script", "<svg", "onclick", "onload", "javascript:"):
            self.assertNotIn(bad, doc.lower())
        self.assertIn('href="https://example.invalid"', doc)
        self.assertIn(".heed-mail-body { font-size: 13px; }", doc)

    def test_storage_stats_and_quota(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "profile.sqlite"
            conn = sqlite3.connect(db)
            conn.execute("CREATE TABLE mailbox_entries (id TEXT PRIMARY KEY, subject TEXT)")
            conn.execute(
                "CREATE TABLE message_content (entry_id TEXT PRIMARY KEY, raw_mime BLOB, fetched_at INTEGER)"
            )
            eml = _build_rich_eml()
            conn.execute("INSERT INTO mailbox_entries VALUES ('e1', 'DEMO-PROJECT Report')")
            conn.execute("INSERT INTO message_content VALUES ('e1', ?, 1700000000)", (eml,))
            conn.commit()
            conn.close()

            stats = heed_render.inspect_storage_stats(db, quota_mb=0.0001)
            self.assertEqual(stats["entries_count"], 1)
            self.assertEqual(stats["raw_mime_count"], 1)
            self.assertEqual(stats["raw_mime_bytes"], len(eml))
            self.assertEqual(stats["top_largest"][0]["entry_id"], "e1")
            self.assertTrue(stats["over_quota"])
            self.assertIsNotNone(stats["cleanup_hint"])

            raw_back = heed_render.read_raw_mime_from_db(db, "e1")
            self.assertEqual(raw_back, eml)

    def test_blocks_css_remote_fetches_and_handles_empty_db(self) -> None:
        cleaned = heed_render._sanitize_style_css(
            '@import url("https://evil.invalid/a.css"); body { background: url(https://evil.invalid/p.png); }'
        )
        self.assertNotIn("@import", cleaned.lower())
        self.assertNotIn("https://evil.invalid", cleaned)
        self.assertIn(".heed-mail-body", cleaned)

        with tempfile.TemporaryDirectory() as tmp:
            empty_db = Path(tmp) / "empty.sqlite"
            conn = sqlite3.connect(empty_db)
            conn.commit()
            conn.close()
            stats = heed_render.inspect_storage_stats(empty_db)
            self.assertEqual(stats["entries_count"], 0)
            self.assertEqual(stats["raw_mime_count"], 0)
            self.assertEqual(stats["derived_counts"], {})

    def test_content_location_fallback_and_oversized_image_skip(self) -> None:
        msg = EmailMessage()
        msg["Subject"] = "Content-Location Test"
        msg.set_content("fallback")
        msg.add_alternative('<img src="cid:logo.png" />', subtype="html")
        payload = msg.get_payload()[1]
        payload.add_related(
            b"\x89PNG\r\n\x1a\n" + b"\x00" * 16,
            maintype="image",
            subtype="png",
            headers=["Content-Location: logo.png"],
        )
        doc, fidelity = heed_render.render_mime_document(msg.as_bytes())
        self.assertEqual(fidelity["cid_resolved"], 1)
        self.assertIn("data:image/png;base64,", doc)

    def test_sniffs_application_octet_stream_inline_png(self) -> None:
        msg = EmailMessage()
        msg["Subject"] = "Aliyun Octet Stream PNG"
        msg.set_content("fallback")
        msg.add_alternative('<img src="cid:__aliyun123" />', subtype="html")
        payload = msg.get_payload()[1]
        payload.add_related(
            b"\x89PNG\r\n\x1a\n" + b"\x00" * 24,
            maintype="application",
            subtype="octet-stream",
            cid="<__aliyun123>",
            filename="pasted.png",
        )
        doc, fidelity = heed_render.render_mime_document(msg.as_bytes())
        self.assertEqual(fidelity["cid_resolved"], 1)
        self.assertEqual(fidelity["cid_resolution_rate"], 1.0)
        self.assertIn("data:image/png;base64,", doc)

    def test_read_raw_mime_from_schema17_tables(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "schema17.sqlite"
            conn = sqlite3.connect(db)
            conn.execute("CREATE TABLE mailbox_entries (id TEXT PRIMARY KEY, subject TEXT)")
            conn.execute(
                "CREATE TABLE mime_sources (id TEXT PRIMARY KEY, raw_mime BLOB, byte_len INTEGER)"
            )
            conn.execute(
                "CREATE TABLE entry_sources (entry_id TEXT PRIMARY KEY, source_id TEXT, revision INTEGER)"
            )
            eml = _build_rich_eml()
            conn.execute("INSERT INTO mailbox_entries VALUES ('e17', '日报')")
            conn.execute("INSERT INTO mime_sources VALUES ('s1', ?, ?)", (eml, len(eml)))
            conn.execute("INSERT INTO entry_sources VALUES ('e17', 's1', 1)")
            conn.commit()
            conn.close()
            self.assertEqual(heed_render.read_raw_mime_from_db(db, "e17"), eml)

    def test_resolve_render_backend_fallback_order(self) -> None:
        from unittest.mock import patch

        with (
            patch.object(heed_render, "_weasyprint_ready", return_value=False),
            patch.object(heed_render, "_find_linux_browser", return_value="/usr/bin/chromium"),
            patch.object(heed_render, "_find_windows_browser", return_value="/mnt/c/chrome.exe"),
        ):
            self.assertEqual(
                heed_render._resolve_render_backend("png", "auto"),
                ("linux-browser", "/usr/bin/chromium"),
            )
            self.assertEqual(
                heed_render._resolve_render_backend("png", "windows-browser"),
                ("windows-browser", "/mnt/c/chrome.exe"),
            )

        with (
            patch.object(heed_render, "_weasyprint_ready", return_value=False),
            patch.object(heed_render, "_find_linux_browser", return_value=None),
            patch.object(heed_render, "_find_windows_browser", return_value="/mnt/c/chrome.exe"),
        ):
            self.assertEqual(
                heed_render._resolve_render_backend("png", "auto"),
                ("windows-browser", "/mnt/c/chrome.exe"),
            )

        with (
            patch.object(heed_render, "_weasyprint_ready", return_value=False),
            patch.object(heed_render, "_find_linux_browser", return_value=None),
            patch.object(heed_render, "_find_windows_browser", return_value=None),
        ):
            with self.assertRaises(RuntimeError):
                heed_render._resolve_render_backend("png", "auto")


if __name__ == "__main__":
    unittest.main()
