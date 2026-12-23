#!/usr/bin/env python3
"""Safe RFC822 MIME -> HTML/PDF/PNG renderer and read-only storage quota inspector for Heed."""

from __future__ import annotations

import base64
import html
import html.parser
import importlib
import importlib.util
import os
import re
import shutil
import sqlite3
import subprocess
import tempfile
import time
from email import policy
from email.parser import BytesParser
from pathlib import Path
from typing import Any

MAX_SINGLE_IMAGE_BYTES = 5 * 1024 * 1024
MAX_TOTAL_INLINE_BYTES = 20 * 1024 * 1024

_DROP_SUBTREE_TAGS = frozenset(
    {"script", "iframe", "object", "embed", "form", "svg", "math", "noscript"}
)
_DROP_VOID_TAGS = frozenset({"meta", "base", "link"})
_URL_ATTRS = frozenset({"href", "src", "action", "formaction", "xlink:href"})
_UNSAFE_SCHEME_RE = re.compile(r"^\s*(?:javascript|vbscript|data\s*:\s*text/html)", re.IGNORECASE)
_STYLE_COLOR_RE = re.compile(r"\b(?:background|background-color|border|color)\s*:", re.IGNORECASE)
_CSS_IMPORT_RE = re.compile(r"@import\s+[^;]+;?", re.IGNORECASE)
_CSS_EXTERNAL_URL_RE = re.compile(
    r"url\(\s*['\"]?\s*(?:https?:|//)[^)]*\)",
    re.IGNORECASE,
)
_ALLOWED_IMAGE_MIMES = frozenset(
    {"image/png", "image/jpeg", "image/jpg", "image/gif", "image/webp", "image/bmp"}
)


def _sanitize_style_css(css_text: str) -> str:
    """Scope root selectors and block remote CSS fetches (@import / external url())."""
    cleaned = _CSS_IMPORT_RE.sub("", css_text)
    cleaned = _CSS_EXTERNAL_URL_RE.sub("none", cleaned)
    return re.sub(r"\b(html|body)\b", ".heed-mail-body", cleaned, flags=re.IGNORECASE)


class _CidAndFidelitySanitizer(html.parser.HTMLParser):
    """Sanitize untrusted email HTML, inline cid: images, and collect render fidelity metrics."""

    def __init__(self, cid_map: dict[str, str], skipped_images: int = 0) -> None:
        super().__init__(convert_charrefs=False)
        self._cid_map = cid_map
        self._out: list[str] = []
        self._drop_depth = 0
        self._in_style = False
        self._style_buf: list[str] = []
        self.table_count = 0
        self.styled_cell_count = 0
        self.inline_image_count = 0
        self.cid_total = 0
        self.cid_resolved = 0
        self.skipped_oversized_images = skipped_images

    def _clean_attrs(self, tag: str, attrs: list[tuple[str, str | None]]) -> str:
        parts: list[str] = []
        for raw_name, raw_val in attrs:
            name = raw_name.lower()
            if name.startswith("on"):
                continue
            val = raw_val or ""
            if tag == "img" and name == "src":
                if val.lower().startswith("cid:"):
                    self.cid_total += 1
                    cid = val[4:].strip().strip("<>").lower()
                    data_uri = self._cid_map.get(cid)
                    if data_uri:
                        self.cid_resolved += 1
                        val = data_uri
                    else:
                        continue
                self.inline_image_count += 1
            elif name in _URL_ATTRS and _UNSAFE_SCHEME_RE.match(val):
                continue
            if tag in ("td", "th") and name == "style" and _STYLE_COLOR_RE.search(val):
                self.styled_cell_count += 1
            parts.append(
                f" {html.escape(name)}"
                if raw_val is None
                else f' {html.escape(name)}="{html.escape(val, quote=True)}"'
            )
        return "".join(parts)

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        if t in _DROP_SUBTREE_TAGS:
            self._drop_depth += 1
            return
        if self._drop_depth or t in _DROP_VOID_TAGS:
            return
        if t == "table":
            self.table_count += 1
        if t == "style":
            self._in_style = True
            self._style_buf.clear()
        self._out.append(f"<{html.escape(t)}{self._clean_attrs(t, attrs)}>")

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        if self._drop_depth or t in _DROP_SUBTREE_TAGS or t in _DROP_VOID_TAGS:
            return
        self._out.append(f"<{html.escape(t)}{self._clean_attrs(t, attrs)} />")

    def handle_endtag(self, tag: str) -> None:
        t = tag.lower()
        if t in _DROP_SUBTREE_TAGS:
            if self._drop_depth > 0:
                self._drop_depth -= 1
            return
        if self._drop_depth or t in _DROP_VOID_TAGS:
            return
        if t == "style" and self._in_style:
            self._out.append(_sanitize_style_css("".join(self._style_buf)))
            self._in_style = False
            self._style_buf.clear()
        self._out.append(f"</{html.escape(t)}>")

    def handle_data(self, data: str) -> None:
        if self._drop_depth:
            return
        if self._in_style:
            self._style_buf.append(data)
        else:
            self._out.append(html.escape(data))

    def handle_entityref(self, name: str) -> None:
        if not self._drop_depth:
            self._out.append(f"&{name};")

    def handle_charref(self, name: str) -> None:
        if not self._drop_depth:
            self._out.append(f"&#{name};")

    def get_html(self) -> str:
        return "".join(self._out)

    def fidelity(self, body_source: str) -> dict[str, Any]:
        rate = (self.cid_resolved / self.cid_total) if self.cid_total else None
        return {
            "body_source": body_source,
            "table_count": self.table_count,
            "styled_cell_count": self.styled_cell_count,
            "inline_image_count": self.inline_image_count,
            "cid_total": self.cid_total,
            "cid_resolved": self.cid_resolved,
            "cid_resolution_rate": rate,
            "skipped_oversized_images": self.skipped_oversized_images,
        }


def _sniff_image_mime(payload: bytes) -> str | None:
    """Detect real raster image MIME type from magic bytes."""
    if payload.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if payload.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if payload.startswith((b"GIF87a", b"GIF89a")):
        return "image/gif"
    if len(payload) >= 12 and payload[:4] == b"RIFF" and payload[8:12] == b"WEBP":
        return "image/webp"
    if payload.startswith(b"BM"):
        return "image/bmp"
    return None


def _extract_mime_parts(
    raw_mime: bytes,
) -> tuple[str | None, str | None, dict[str, str], dict[str, str], int]:
    msg = BytesParser(policy=policy.default).parsebytes(raw_mime)
    headers = {
        "subject": str(msg.get("Subject", "")),
        "from": str(msg.get("From", "")),
        "to": str(msg.get("To", "")),
        "cc": str(msg.get("Cc", "")),
        "date": str(msg.get("Date", "")),
    }
    html_part: str | None = None
    plain_part: str | None = None
    cid_map: dict[str, str] = {}
    total_inline_bytes = 0
    skipped_images = 0

    parts = msg.walk() if msg.is_multipart() else [msg]
    for part in parts:
        if part.is_multipart():
            continue
        ctype = part.get_content_type().lower()
        cid_key = (part.get("Content-ID") or "").strip().strip("<>").lower()
        if not cid_key:
            cid_key = (part.get("Content-Location") or "").strip().lower()
        if cid_key and (ctype in _ALLOWED_IMAGE_MIMES or ctype == "application/octet-stream"):
            payload = part.get_payload(decode=True)
            if payload:
                effective_mime = ctype if ctype in _ALLOWED_IMAGE_MIMES else _sniff_image_mime(payload)
                if not effective_mime:
                    continue
                if (
                    len(payload) > MAX_SINGLE_IMAGE_BYTES
                    or total_inline_bytes + len(payload) > MAX_TOTAL_INLINE_BYTES
                ):
                    skipped_images += 1
                    continue
                total_inline_bytes += len(payload)
                b64 = base64.b64encode(payload).decode("ascii")
                cid_map[cid_key] = f"data:{effective_mime};base64,{b64}"
            continue
        disp = (part.get_content_disposition() or "").lower()
        if disp == "attachment":
            continue
        if ctype == "text/html" and html_part is None:
            html_part = part.get_content()
        elif ctype == "text/plain" and plain_part is None:
            plain_part = part.get_content()
    return html_part, plain_part, cid_map, headers, skipped_images


def render_mime_document(raw_mime: bytes, width: int = 960) -> tuple[str, dict[str, Any]]:
    """Render raw RFC822 MIME bytes into a self-contained HTML card plus fidelity metrics."""
    html_part, plain_part, cid_map, headers, skipped_images = _extract_mime_parts(raw_mime)
    sanitizer = _CidAndFidelitySanitizer(cid_map, skipped_images=skipped_images)
    if html_part is not None:
        sanitizer.feed(html_part)
        sanitizer.close()
        body_html = f'<div class="heed-mail-body">{sanitizer.get_html()}</div>'
        fidelity = sanitizer.fidelity("mime-html")
    else:
        escaped = html.escape(plain_part or "")
        body_html = f'<pre class="heed-plain-body">{escaped}</pre>'
        fidelity = sanitizer.fidelity("mime-plain")

    meta_rows = []
    for label, key in (
        ("发件人 / From", "from"),
        ("时间 / Date", "date"),
        ("收件人 / To", "to"),
        ("抄送 / Cc", "cc"),
    ):
        val = headers.get(key, "")
        if val:
            meta_rows.append(f"<tr><th>{html.escape(label)}</th><td>{html.escape(val)}</td></tr>")
    meta_html = "\n".join(meta_rows)
    doc = f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <title>{html.escape(headers["subject"] or "Heed Message")}</title>
  <style>
    @page {{ size: {int(width) + 80}px 1500px; margin: 16px; }}
    * {{ box-sizing: border-box; }}
    body {{
      margin: 0; padding: 16px; background: #f5f7fa;
      font-family: "Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC", sans-serif;
      color: #1f2329; font-size: 13.5px; line-height: 1.55;
    }}
    .card {{
      width: 100%; max-width: {int(width)}px; margin: 0 auto; background: #ffffff;
      border: 1px solid #d0d7de; border-radius: 6px; overflow: hidden;
    }}
    .hdr {{ padding: 14px 18px; background: #f6f8fa; border-bottom: 1px solid #d0d7de; }}
    .hdr h1 {{ margin: 0 0 8px; font-size: 17px; line-height: 1.35; }}
    .meta {{ width: 100%; border-collapse: collapse; font-size: 12.5px; }}
    .meta th {{ width: 120px; text-align: left; color: #646a73; padding: 2px 8px 2px 0; vertical-align: top; }}
    .meta td {{ padding: 2px 0; word-break: break-word; }}
    .content {{ padding: 16px 18px; overflow-x: visible; }}
    .heed-mail-body table {{ border-collapse: collapse; max-width: 100%; }}
    .heed-mail-body th, .heed-mail-body td {{ word-break: break-word; }}
    .heed-mail-body img {{ max-width: 100%; height: auto; }}
    .heed-plain-body {{ margin: 0; white-space: pre-wrap; word-break: break-word; font-family: ui-monospace, Consolas, monospace; font-size: 13px; }}
  </style>
</head>
<body>
  <div class="card">
    <div class="hdr">
      <h1>{html.escape(headers["subject"] or "(无主题)")}</h1>
      <table class="meta">{meta_html}</table>
    </div>
    <div class="content">{body_html}</div>
  </div>
</body>
</html>
"""
    return doc, fidelity


def read_raw_mime_from_db(db_path: Path, entry_id: str) -> bytes:
    uri = f"file:{db_path.resolve()}?mode=ro"
    conn = sqlite3.connect(uri, uri=True)
    try:
        tables = {
            row[0]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type='table'"
            ).fetchall()
        }
        row = None
        if "entry_sources" in tables and "mime_sources" in tables:
            row = conn.execute(
                "SELECT ms.raw_mime FROM entry_sources es "
                "JOIN mime_sources ms ON ms.id = es.source_id "
                "WHERE es.entry_id = ?",
                (entry_id,),
            ).fetchone()
        if (not row or row[0] is None) and "message_content" in tables:
            row = conn.execute(
                "SELECT raw_mime FROM message_content WHERE entry_id = ?",
                (entry_id,),
            ).fetchone()
    finally:
        conn.close()
    if not row or row[0] is None:
        raise KeyError(f"No cached raw_mime for entry_id={entry_id!r}")
    return bytes(row[0])


_LINUX_BROWSER_CANDIDATES = (
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
)
_WINDOWS_BROWSER_CANDIDATES = (
    Path("/mnt/c/Program Files/Google/Chrome/Application/chrome.exe"),
    Path("/mnt/c/Program Files (x86)/Google/Chrome/Application/chrome.exe"),
    Path("/mnt/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"),
    Path("/mnt/c/Program Files/Microsoft/Edge/Application/msedge.exe"),
)


def _find_linux_browser() -> str | None:
    for name in _LINUX_BROWSER_CANDIDATES:
        found = shutil.which(name)
        if found:
            return found
    return None


def _find_windows_browser() -> str | None:
    for candidate in _WINDOWS_BROWSER_CANDIDATES:
        if candidate.is_file():
            return str(candidate)
    return None


def _weasyprint_ready(fmt: str) -> bool:
    if importlib.util.find_spec("weasyprint") is None:
        return False
    if fmt == "png":
        return (
            importlib.util.find_spec("pypdfium2") is not None
            and importlib.util.find_spec("PIL.Image") is not None
        )
    return True


def _resolve_render_backend(fmt: str, backend: str = "auto") -> tuple[str, str | None]:
    if backend not in ("auto", "weasyprint", "linux-browser", "windows-browser"):
        raise ValueError(f"Unsupported render backend: {backend!r}")
    if backend == "weasyprint":
        if not _weasyprint_ready(fmt):
            raise RuntimeError(
                f"Format {fmt!r} via weasyprint requires weasyprint"
                + (" (and pypdfium2 + pillow for PNG)." if fmt == "png" else ".")
            )
        return "weasyprint", None
    if backend == "linux-browser":
        exe = _find_linux_browser()
        if not exe:
            raise RuntimeError("No Linux Chromium/Chrome binary found on PATH.")
        return "linux-browser", exe
    if backend == "windows-browser":
        exe = _find_windows_browser()
        if not exe:
            raise RuntimeError("No Windows Chrome/Edge binary found under /mnt/c/Program Files.")
        return "windows-browser", exe
    if _weasyprint_ready(fmt):
        return "weasyprint", None
    linux_exe = _find_linux_browser()
    if linux_exe:
        return "linux-browser", linux_exe
    win_exe = _find_windows_browser()
    if win_exe:
        return "windows-browser", win_exe
    raise RuntimeError(
        f"Format {fmt!r} requires weasyprint or a Chromium/Chrome/Edge browser. Use --format html."
    )


def _windows_temp_root() -> Path | None:
    try:
        raw = subprocess.check_output(
            ["cmd.exe", "/c", "echo %TEMP%"],
            stdin=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=10,
        ).strip()
        if not raw:
            return None
        wsl = subprocess.check_output(["wslpath", "-u", raw], text=True, timeout=10).strip()
        path = Path(wsl)
        return path if path.is_dir() else None
    except (OSError, subprocess.SubprocessError):
        return None


def _export_via_browser(
    html_doc: str,
    output_path: Path,
    fmt: str,
    browser_exe: str,
    *,
    is_windows: bool,
    width: int = 1280,
) -> dict[str, Any]:
    started = time.monotonic()
    resolved_out = output_path.resolve()
    win_width = max(int(width) + 64, 640)
    win_height = 2400
    tmp_base = _windows_temp_root() if is_windows else resolved_out.parent
    if tmp_base is None:
        tmp_base = resolved_out.parent
    with tempfile.TemporaryDirectory(
        prefix="heed-render-", dir=tmp_base, ignore_cleanup_errors=True
    ) as tmp:
        tmp_dir = Path(tmp)
        html_path = tmp_dir / "mail.html"
        html_path.write_text(html_doc, encoding="utf-8")
        stage_out = tmp_dir / f"mail.{fmt}"
        if is_windows:
            html_arg = subprocess.check_output(
                ["wslpath", "-w", str(html_path)], text=True, timeout=10
            ).strip()
            out_arg = subprocess.check_output(
                ["wslpath", "-w", str(stage_out)], text=True, timeout=10
            ).strip()
            slash_path = html_arg.replace("\\", "/")
            file_url = (
                f"file:{slash_path}" if slash_path.startswith("//") else f"file:///{slash_path}"
            )
        else:
            file_url = html_path.as_uri()
            out_arg = str(stage_out)
        cmd = [
            browser_exe,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--no-first-run",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-dev-shm-usage",
            "--disable-crash-reporter",
            "--disable-component-update",
            "--hide-scrollbars",
        ]
        if is_windows:
            profile_dir = tmp_dir / "profile"
            profile_dir.mkdir(exist_ok=True)
            profile_arg = subprocess.check_output(
                ["wslpath", "-w", str(profile_dir)], text=True, timeout=10
            ).strip()
            cmd.append(f"--user-data-dir={profile_arg}")
        if fmt == "pdf":
            cmd.extend(["--no-pdf-header-footer", f"--print-to-pdf={out_arg}", file_url])
        else:
            cmd.extend(
                [
                    f"--window-size={win_width},{win_height}",
                    f"--screenshot={out_arg}",
                    file_url,
                ]
            )
        log_path = tmp_dir / "browser.log"
        rc: int | None
        with log_path.open("w", encoding="utf-8") as log_file:
            if is_windows:
                proc = subprocess.Popen(
                    cmd,
                    stdin=subprocess.DEVNULL,
                    stdout=log_file,
                    stderr=subprocess.STDOUT,
                    cwd="/mnt/c",
                )
                deadline = time.monotonic() + 60.0
                last_size: int | None = None
                stable_polls = 0
                try:
                    while time.monotonic() < deadline:
                        rc = proc.poll()
                        if stage_out.exists():
                            size = stage_out.stat().st_size
                            if size > 0:
                                if size == last_size:
                                    stable_polls += 1
                                    if stable_polls >= 2:
                                        break
                                else:
                                    last_size = size
                                    stable_polls = 0
                        if rc is not None:
                            break
                        time.sleep(0.3)
                    else:
                        detail = log_path.read_text(encoding="utf-8", errors="replace").strip()[
                            -240:
                        ]
                        proc.kill()
                        try:
                            proc.wait(timeout=3)
                        except subprocess.TimeoutExpired:
                            pass
                        raise RuntimeError(
                            f"Browser render timed out after 60s: {detail}"
                        )
                finally:
                    if proc.poll() is None:
                        proc.terminate()
                        try:
                            proc.wait(timeout=3)
                        except subprocess.TimeoutExpired:
                            proc.kill()
                            try:
                                proc.wait(timeout=3)
                            except subprocess.TimeoutExpired:
                                pass
                rc = proc.returncode if proc.returncode is not None else 0
            else:
                try:
                    done = subprocess.run(
                        cmd,
                        stdin=subprocess.DEVNULL,
                        stdout=log_file,
                        stderr=subprocess.STDOUT,
                        timeout=60,
                        check=False,
                    )
                    rc = done.returncode
                except subprocess.TimeoutExpired as exc:
                    detail = log_path.read_text(encoding="utf-8", errors="replace").strip()[-240:]
                    raise RuntimeError(f"Browser render timed out after 60s: {detail}") from exc
        if not stage_out.exists() or stage_out.stat().st_size == 0 or (not is_windows and rc != 0):
            detail = log_path.read_text(encoding="utf-8", errors="replace").strip()[-240:]
            raise RuntimeError(f"Browser render failed (rc={rc}): {detail}")
        fd, sibling_name = tempfile.mkstemp(
            dir=resolved_out.parent, prefix=f".{resolved_out.name}.", suffix=".tmp"
        )
        os.close(fd)
        sibling_path = Path(sibling_name)
        try:
            shutil.copyfile(stage_out, sibling_path)
            os.replace(sibling_path, resolved_out)
        except Exception:
            sibling_path.unlink(missing_ok=True)
            raise
    elapsed_ms = int((time.monotonic() - started) * 1000)
    return {
        "backend": "windows-browser" if is_windows else "linux-browser",
        "pages": 1,
        "viewport_width": win_width,
        "viewport_height": win_height,
        "elapsed_ms": elapsed_ms,
    }


def export_rendered_output(
    html_doc: str,
    output_path: Path,
    fmt: str,
    *,
    backend: str = "auto",
    width: int = 1280,
) -> dict[str, Any]:
    """Export rendered HTML to HTML/PDF/PNG and return backend + geometry metadata."""
    output_path.parent.mkdir(parents=True, exist_ok=True)
    if fmt == "html":
        output_path.write_text(html_doc, encoding="utf-8")
        return {"backend": "builtin-html", "pages": 1}
    chosen, browser_exe = _resolve_render_backend(fmt, backend)
    if chosen in ("linux-browser", "windows-browser"):
        assert browser_exe is not None
        return _export_via_browser(
            html_doc,
            output_path,
            fmt,
            browser_exe,
            is_windows=(chosen == "windows-browser"),
            width=width,
        )
    weasyprint = importlib.import_module("weasyprint")
    doc = weasyprint.HTML(string=html_doc)
    if fmt == "pdf":
        doc.write_pdf(str(output_path.resolve()))
        return {"backend": "weasyprint"}
    with tempfile.TemporaryDirectory(prefix="heed-render-") as tmp:
        pdf_path = Path(tmp) / "mail.pdf"
        doc.write_pdf(str(pdf_path))
        pdfium = importlib.import_module("pypdfium2")
        pil_image = importlib.import_module("PIL.Image")
        pdf = pdfium.PdfDocument(str(pdf_path))
        try:
            images = [pdf[i].render(scale=2.0).to_pil().convert("RGB") for i in range(len(pdf))]
        finally:
            pdf.close()
        if not images:
            raise RuntimeError("WeasyPrint rendered an empty PDF.")
        if len(images) == 1:
            images[0].save(str(output_path.resolve()))
            return {
                "backend": "weasyprint",
                "pages": 1,
                "width": images[0].width,
                "height": images[0].height,
            }
        total_w = max(i.width for i in images)
        total_h = sum(i.height for i in images)
        canvas = pil_image.new("RGB", (total_w, total_h), (255, 255, 255))
        y = 0
        for img in images:
            canvas.paste(img, (0, y))
            y += img.height
        canvas.save(str(output_path.resolve()))
        return {
            "backend": "weasyprint",
            "pages": len(images),
            "width": total_w,
            "height": total_h,
        }


def inspect_storage_stats(db_path: Path, quota_mb: float | None = None) -> dict[str, Any]:
    """Inspect SQLite/WAL sizes, raw MIME totals, derived row counts, and quota status."""
    resolved = db_path.resolve()
    db_bytes = resolved.stat().st_size if resolved.exists() else 0
    wal_path = Path(f"{resolved}-wal")
    shm_path = Path(f"{resolved}-shm")
    wal_bytes = wal_path.stat().st_size if wal_path.exists() else 0
    shm_bytes = shm_path.stat().st_size if shm_path.exists() else 0
    total_bytes = db_bytes + wal_bytes + shm_bytes

    uri = f"file:{resolved}?mode=ro"
    conn = sqlite3.connect(uri, uri=True)
    try:
        tables = {
            row[0]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type='table'"
            ).fetchall()
        }
        entries_count = (
            conn.execute("SELECT COUNT(*) FROM mailbox_entries").fetchone()[0]
            if "mailbox_entries" in tables
            else 0
        )
        if "mime_sources" in tables:
            raw_count, raw_bytes = conn.execute(
                "SELECT COUNT(*), COALESCE(SUM(byte_len), 0) FROM mime_sources"
            ).fetchone()
            if "entry_sources" in tables and "mailbox_entries" in tables:
                top_rows = conn.execute(
                    "SELECT COALESCE(es.entry_id, ms.id), ms.byte_len, COALESCE(me.subject, ''), ms.id "
                    "FROM mime_sources ms "
                    "LEFT JOIN entry_sources es ON es.source_id = ms.id "
                    "LEFT JOIN mailbox_entries me ON me.id = es.entry_id "
                    "ORDER BY ms.byte_len DESC LIMIT 5"
                ).fetchall()
            else:
                top_rows = conn.execute(
                    "SELECT id, byte_len, '', id FROM mime_sources ORDER BY byte_len DESC LIMIT 5"
                ).fetchall()
        elif "message_content" in tables:
            raw_count, raw_bytes = conn.execute(
                "SELECT COUNT(*), COALESCE(SUM(LENGTH(raw_mime)), 0) FROM message_content"
            ).fetchone()
            top_rows = (
                conn.execute(
                    "SELECT mc.entry_id, LENGTH(mc.raw_mime) AS sz, me.subject, NULL "
                    "FROM message_content mc "
                    "LEFT JOIN mailbox_entries me ON me.id = mc.entry_id "
                    "ORDER BY sz DESC LIMIT 5"
                ).fetchall()
                if "mailbox_entries" in tables
                else conn.execute(
                    "SELECT entry_id, LENGTH(raw_mime) AS sz, '', NULL "
                    "FROM message_content ORDER BY sz DESC LIMIT 5"
                ).fetchall()
            )
        else:
            raw_count, raw_bytes, top_rows = 0, 0, []

        derived_counts: dict[str, int] = {}
        for tbl in ("mime_parts", "attachments", "documents", "chunks", "vectors"):
            if tbl in tables:
                derived_counts[tbl] = conn.execute(f"SELECT COUNT(*) FROM {tbl}").fetchone()[0]
    finally:
        conn.close()

    quota_bytes = int(quota_mb * 1024 * 1024) if quota_mb is not None else None
    over_quota = quota_bytes is not None and total_bytes > quota_bytes
    return {
        "db_path": str(resolved),
        "db_bytes": db_bytes,
        "wal_bytes": wal_bytes,
        "shm_bytes": shm_bytes,
        "total_bytes": total_bytes,
        "total_mb": round(total_bytes / (1024 * 1024), 2),
        "entries_count": entries_count,
        "raw_mime_count": raw_count,
        "raw_mime_bytes": raw_bytes,
        "derived_counts": derived_counts,
        "top_largest": [
            {
                "entry_id": r[0],
                "raw_mime_bytes": r[1],
                "subject": r[2] or "",
                **({"source_id": r[3]} if len(r) > 3 and r[3] is not None else {}),
            }
            for r in top_rows
        ],
        "quota_mb": quota_mb,
        "over_quota": over_quota,
        "cleanup_hint": "heed --db <profile.sqlite> storage preview-cleanup" if over_quota else None,
    }
