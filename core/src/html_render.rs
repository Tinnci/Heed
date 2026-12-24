//! Pure-Rust RFC822 MIME -> sandboxed HTML/`cid:` sanitizer for desktop preview.
//!
//! No network fetches, filesystem reads, or database access. Designed to be rendered
//! inside `<iframe sandbox="" referrerPolicy="no-referrer" srcDoc={...}>` with an
//! inner `<meta http-equiv="Content-Security-Policy">` defense-in-depth header.

use std::collections::HashMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use mail_parser::{MessageParser, MimeHeaders, PartType};
use serde::Serialize;

pub const MAX_SINGLE_IMAGE_BYTES: usize = 1024 * 1024;
pub const MAX_TOTAL_INLINE_BYTES: usize = 2 * 1024 * 1024;

const DROP_SUBTREE_TAGS: &[&str] = &[
    "script", "iframe", "object", "embed", "form", "svg", "math", "noscript",
];
const DROP_VOID_TAGS: &[&str] = &["meta", "base", "link"];
const INNER_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RenderedMessageHtml {
    pub has_html: bool,
    pub html: Option<String>,
    pub inline_images_inlined: usize,
    pub remote_urls_blocked: usize,
    pub fidelity: &'static str,
}

impl RenderedMessageHtml {
    pub fn none() -> Self {
        Self {
            has_html: false,
            html: None,
            inline_images_inlined: 0,
            remote_urls_blocked: 0,
            fidelity: "none",
        }
    }
}

/// Parses raw RFC822 MIME bytes and returns a sanitized, self-contained HTML document
/// suitable for a sandboxed iframe, or `fidelity: "none"` if no HTML part exists.
pub fn render_raw_mime_html(raw_mime: &[u8]) -> RenderedMessageHtml {
    let Some(message) = MessageParser::default().parse(raw_mime) else {
        return RenderedMessageHtml::none();
    };

    let mut html_body: Option<String> = None;
    let mut cid_map: HashMap<String, String> = HashMap::new();
    let mut total_inline_bytes = 0usize;

    for part in &message.parts {
        if matches!(part.body, PartType::Multipart(_)) {
            continue;
        }
        if html_body.is_none()
            && let PartType::Html(html) = &part.body
        {
            html_body = Some(html.as_ref().to_owned());
            continue;
        }
        let cid_key = part
            .content_id()
            .map(normalize_cid)
            .filter(|s| !s.is_empty());
        let loc_key = part
            .content_location()
            .map(normalize_cid)
            .filter(|s| !s.is_empty());
        if cid_key.is_none() && loc_key.is_none() {
            continue;
        }

        let declared = part.content_type().map(|ct| {
            format!(
                "{}/{}",
                ct.c_type,
                ct.c_subtype.as_deref().unwrap_or("octet-stream")
            )
            .to_ascii_lowercase()
        });
        let allowed_declared = matches!(
            declared.as_deref(),
            Some(
                "image/png"
                    | "image/jpeg"
                    | "image/jpg"
                    | "image/gif"
                    | "image/webp"
                    | "image/bmp"
                    | "application/octet-stream"
            )
        );
        if !allowed_declared {
            continue;
        }

        let payload = part.contents();
        if payload.is_empty() {
            continue;
        }
        let Some(sniffed_mime) = sniff_image_mime(payload) else {
            continue;
        };
        if payload.len() > MAX_SINGLE_IMAGE_BYTES
            || total_inline_bytes.saturating_add(payload.len()) > MAX_TOTAL_INLINE_BYTES
        {
            continue;
        }
        total_inline_bytes = total_inline_bytes.saturating_add(payload.len());
        let data_uri = format!("data:{sniffed_mime};base64,{}", STANDARD.encode(payload));
        if let Some(key) = cid_key {
            cid_map.entry(key).or_insert_with(|| data_uri.clone());
        }
        if let Some(key) = loc_key {
            cid_map.entry(key).or_insert(data_uri);
        }
    }

    let Some(raw_html) = html_body else {
        return RenderedMessageHtml::none();
    };

    let mut sanitizer = Sanitizer::new(&cid_map);
    sanitizer.sanitize(&raw_html);
    let doc = wrap_document(&sanitizer.out);
    RenderedMessageHtml {
        has_html: true,
        html: Some(doc),
        inline_images_inlined: sanitizer.inline_images_inlined,
        remote_urls_blocked: sanitizer.remote_urls_blocked,
        fidelity: "html_sanitized",
    }
}

fn normalize_cid(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase()
}

fn sniff_image_mime(payload: &[u8]) -> Option<&'static str> {
    if payload.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if payload.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if payload.starts_with(b"GIF87a") || payload.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if payload.len() >= 12 && &payload[0..4] == b"RIFF" && &payload[8..12] == b"WEBP" {
        Some("image/webp")
    } else if payload.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

fn wrap_document(body_html: &str) -> String {
    format!(
        "<!DOCTYPE html>\n\
<html lang=\"zh-CN\">\n\
<head>\n\
<meta charset=\"UTF-8\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"{INNER_CSP}\">\n\
<style>\n\
*{{box-sizing:border-box;}}\n\
body{{margin:0;padding:12px;background:#ffffff;color:#1f2329;font-family:system-ui,-apple-system,\"Microsoft YaHei\",\"PingFang SC\",\"Noto Sans CJK SC\",sans-serif;font-size:13.5px;line-height:1.55;}}\n\
.heed-mail-body table{{border-collapse:collapse;max-width:100%;}}\n\
.heed-mail-body th,.heed-mail-body td{{word-break:break-word;}}\n\
.heed-mail-body img{{max-width:100%;height:auto;}}\n\
</style>\n\
</head>\n\
<body>\n\
<div class=\"heed-mail-body\">{body_html}</div>\n\
</body>\n\
</html>"
    )
}

struct Sanitizer<'a> {
    cid_map: &'a HashMap<String, String>,
    out: String,
    drop_stack: Vec<String>,
    inline_images_inlined: usize,
    remote_urls_blocked: usize,
}

impl<'a> Sanitizer<'a> {
    fn new(cid_map: &'a HashMap<String, String>) -> Self {
        Self {
            cid_map,
            out: String::new(),
            drop_stack: Vec::new(),
            inline_images_inlined: 0,
            remote_urls_blocked: 0,
        }
    }

    fn sanitize(&mut self, input: &str) {
        let bytes = input.as_bytes();
        let mut pos = 0usize;

        while pos < bytes.len() {
            let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
                if self.drop_stack.is_empty() {
                    escape_text(&input[pos..], &mut self.out);
                }
                break;
            };
            let lt = pos + rel_lt;
            if lt > pos && self.drop_stack.is_empty() {
                escape_text(&input[pos..lt], &mut self.out);
            }

            if bytes[lt..].starts_with(b"<!--") {
                pos = find_subslice(&bytes[lt + 4..], b"-->")
                    .map_or(bytes.len(), |end| lt + 4 + end + 3);
                continue;
            }
            if bytes[lt..].starts_with(b"<!") || bytes[lt..].starts_with(b"<?") {
                pos = bytes[lt + 2..]
                    .iter()
                    .position(|&b| b == b'>')
                    .map_or(bytes.len(), |end| lt + 2 + end + 1);
                continue;
            }

            let Some(tag_end) = find_tag_end(bytes, lt + 1) else {
                if self.drop_stack.is_empty() {
                    escape_text(&input[lt..], &mut self.out);
                }
                break;
            };
            let inside = &input[lt + 1..tag_end];
            pos = tag_end + 1;

            if let Some(rest) = inside.strip_prefix('/') {
                let name = read_tag_name(rest).to_ascii_lowercase();
                if name.is_empty() {
                    continue;
                }
                if let Some(idx) = self.drop_stack.iter().rposition(|t| t == &name) {
                    self.drop_stack.truncate(idx);
                    continue;
                }
                if !self.drop_stack.is_empty() || DROP_VOID_TAGS.contains(&name.as_str()) {
                    continue;
                }
                self.out.push_str("</");
                escape_ident(&name, &mut self.out);
                self.out.push('>');
                continue;
            }

            let name = read_tag_name(inside).to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            let raw_attrs = &inside[name.len()..];
            let self_closing = raw_attrs.trim_end().ends_with('/');
            let attrs_str = if self_closing {
                let trimmed = raw_attrs.trim_end();
                &trimmed[..trimmed.len() - 1]
            } else {
                raw_attrs
            };

            if DROP_SUBTREE_TAGS.contains(&name.as_str()) {
                if !self_closing {
                    self.drop_stack.push(name);
                }
                continue;
            }
            if !self.drop_stack.is_empty() || DROP_VOID_TAGS.contains(&name.as_str()) {
                continue;
            }

            if name == "style" && !self_closing {
                let (css_end, next_pos) = find_closing_tag(input, pos, "style");
                let cleaned_css = self.scrub_css(&input[pos..css_end], true);
                self.out.push_str("<style>");
                self.out.push_str(&cleaned_css);
                self.out.push_str("</style>");
                pos = next_pos;
                continue;
            }

            let cleaned_attrs = self.clean_attrs(&name, attrs_str);
            self.out.push('<');
            escape_ident(&name, &mut self.out);
            self.out.push_str(&cleaned_attrs);
            if self_closing {
                self.out.push_str(" />");
            } else {
                self.out.push('>');
            }
        }
    }

    fn clean_attrs(&mut self, tag: &str, attrs_str: &str) -> String {
        let mut out = String::new();
        for (raw_name, raw_val) in parse_attrs(attrs_str) {
            let name = raw_name.to_ascii_lowercase();
            if name.is_empty() || name.starts_with("on") {
                continue;
            }
            let Some(val) = raw_val else {
                if matches!(
                    name.as_str(),
                    "href" | "src" | "srcset" | "background" | "poster" | "action" | "formaction"
                ) {
                    continue;
                }
                out.push(' ');
                escape_ident(&name, &mut out);
                continue;
            };

            let decoded = decode_minimal_entities(val);
            match name.as_str() {
                "style" => {
                    let cleaned = self.scrub_css(&decoded, false);
                    push_attr(&mut out, &name, &cleaned);
                }
                "src" if tag == "img" => {
                    let trimmed = decoded.trim();
                    if let Some(cid_raw) = strip_ascii_prefix(trimmed, "cid:") {
                        let key = normalize_cid(cid_raw);
                        if let Some(data_uri) = self.cid_map.get(&key) {
                            self.inline_images_inlined += 1;
                            push_attr(&mut out, &name, data_uri);
                        }
                    } else if is_safe_raster_data_uri(trimmed) {
                        push_attr(&mut out, &name, trimmed);
                    } else if !trimmed.is_empty() {
                        self.remote_urls_blocked += 1;
                    }
                }
                "src" | "poster" if matches!(tag, "video" | "audio" | "source") => {
                    let trimmed = decoded.trim();
                    if !trimmed.is_empty() {
                        self.remote_urls_blocked += 1;
                    }
                }
                "srcset" | "background" => {
                    let trimmed = decoded.trim();
                    if !trimmed.is_empty() {
                        self.remote_urls_blocked += 1;
                    }
                }
                "href" | "xlink:href" | "src" | "action" | "formaction" => {
                    if is_unsafe_scheme(&decoded) {
                        continue;
                    }
                    push_attr(&mut out, &name, &decoded);
                }
                _ => {
                    push_attr(&mut out, &name, &decoded);
                }
            }
        }
        out
    }

    fn scrub_css(&mut self, css: &str, scope_root: bool) -> String {
        let without_import = strip_css_at_import(css);
        let (without_urls, blocked) = strip_css_urls(&without_import);
        self.remote_urls_blocked += blocked;
        if scope_root {
            scope_root_selectors(&without_urls)
        } else {
            without_urls
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn find_closing_tag(input: &str, start: usize, tag: &str) -> (usize, usize) {
    let bytes = input.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            return (bytes.len(), bytes.len());
        };
        let lt = i + rel;
        if bytes[lt + 1..].starts_with(b"/") {
            let after_slash = &input[lt + 2..];
            let candidate = read_tag_name(after_slash);
            if candidate.eq_ignore_ascii_case(tag)
                && let Some(end_rel) = bytes[lt + 2..].iter().position(|&b| b == b'>')
            {
                return (lt, lt + 2 + end_rel + 1);
            }
        }
        i = lt + 1;
    }
    (bytes.len(), bytes.len())
}

fn read_tag_name(s: &str) -> &str {
    let end = s
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'-' || b == b':'))
        .unwrap_or(s.len());
    &s[..end]
}

fn parse_attrs(input: &str) -> Vec<(&str, Option<&str>)> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut attrs = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &input[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            if !name.is_empty() {
                attrs.push((name, None));
            }
            if i < bytes.len() && bytes[i] == b'/' {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            attrs.push((name, Some("")));
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let slice = &input[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            slice
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &input[val_start..i]
        };
        attrs.push((name, Some(val)));
    }
    attrs
}

fn push_attr(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    escape_ident(name, out);
    out.push_str("=\"");
    escape_attr(value, out);
    out.push('"');
}

fn escape_ident(raw: &str, out: &mut String) {
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':' {
            out.push(ch);
        }
    }
}

fn escape_text(raw: &str, out: &mut String) {
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

fn escape_attr(raw: &str, out: &mut String) {
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
}

fn decode_minimal_entities(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'#') {
            chars.next();
            let is_hex = matches!(chars.peek(), Some('x' | 'X'));
            let hex_prefix = if is_hex { chars.next() } else { None };
            let mut digits = String::new();
            let max_len = if is_hex { 8 } else { 10 };
            while let Some(&next) = chars.peek() {
                let valid = if is_hex {
                    next.is_ascii_hexdigit()
                } else {
                    next.is_ascii_digit()
                };
                if !valid || digits.len() >= max_len {
                    break;
                }
                digits.push(next);
                chars.next();
            }
            if !digits.is_empty() {
                if chars.peek() == Some(&';') {
                    chars.next();
                }
                let code = if is_hex {
                    u32::from_str_radix(&digits, 16).ok()
                } else {
                    digits.parse::<u32>().ok()
                };
                if let Some(c) = code.and_then(char::from_u32) {
                    out.push(c);
                    continue;
                }
            }
            out.push_str("&#");
            if let Some(p) = hex_prefix {
                out.push(p);
            }
            out.push_str(&digits);
            continue;
        }
        let mut entity = String::new();
        let mut closed = false;
        while let Some(&next) = chars.peek() {
            if next == ';' {
                chars.next();
                closed = true;
                break;
            }
            if entity.len() >= 10 || next.is_ascii_whitespace() || next == '&' {
                break;
            }
            entity.push(next);
            chars.next();
        }
        if !closed {
            out.push('&');
            out.push_str(&entity);
            continue;
        }
        let decoded = match entity.as_str() {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => None,
        };
        if let Some(c) = decoded {
            out.push(c);
        } else {
            out.push('&');
            out.push_str(&entity);
            out.push(';');
        }
    }
    out
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let p = prefix.as_bytes();
    if bytes.len() >= p.len() && bytes[..p.len()].eq_ignore_ascii_case(p) {
        s.get(p.len()..)
    } else {
        None
    }
}

fn is_safe_raster_data_uri(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    matches!(
        lower.split(';').next(),
        Some(
            "data:image/png"
                | "data:image/jpeg"
                | "data:image/jpg"
                | "data:image/gif"
                | "data:image/webp"
                | "data:image/bmp"
        )
    )
}

fn is_unsafe_scheme(url: &str) -> bool {
    // Strip ASCII whitespace and control characters to catch obfuscated schemes.
    let compact: String = url
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    compact.starts_with("javascript:")
        || compact.starts_with("vbscript:")
        || compact.starts_with("data:text/html")
        || compact.starts_with("data:image/svg")
}

fn is_css_at_import(after_at: &str) -> bool {
    let bytes = after_at.as_bytes();
    let mut i = 0usize;
    let mut decoded = [0u8; 6];
    let mut count = 0usize;
    while count < 6 && i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return false;
            }
            if bytes[i].is_ascii_hexdigit() {
                let start = i;
                while i < bytes.len() && i - start < 6 && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let Ok(code) = u32::from_str_radix(&after_at[start..i], 16) else {
                    return false;
                };
                if i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'\x0c') {
                    if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                let Ok(b) = u8::try_from(code) else {
                    return false;
                };
                decoded[count] = b.to_ascii_lowercase();
                count += 1;
            } else {
                decoded[count] = bytes[i].to_ascii_lowercase();
                i += 1;
                count += 1;
            }
        } else {
            decoded[count] = bytes[i].to_ascii_lowercase();
            i += 1;
            count += 1;
        }
    }
    if count != 6 || &decoded != b"import" {
        return false;
    }
    // Ensure "import" is not merely a prefix of a longer at-rule identifier.
    if i < bytes.len() {
        let next = bytes[i];
        if next.is_ascii_alphanumeric() || next == b'-' || next == b'_' {
            return false;
        }
    }
    true
}

fn strip_css_at_import(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    let bytes = css.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'@' && is_css_at_import(&css[i + 1..]) {
            if let Some(semi) = bytes[i..].iter().position(|&b| b == b';') {
                i += semi + 1;
            } else {
                break;
            }
            continue;
        }
        let ch = css[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_css_urls(css: &str) -> (String, usize) {
    let mut out = String::with_capacity(css.len());
    let mut blocked = 0usize;
    let mut i = 0usize;
    let bytes = css.as_bytes();
    while i < bytes.len() {
        if let Some(after) = strip_ascii_prefix(&css[i..], "url") {
            let ws = after.len() - after.trim_start().len();
            if after[ws..].starts_with('(') {
                let open_pos = i + 3 + ws;
                blocked += 1;
                out.push_str("none");
                if let Some(close_rel) = bytes[open_pos + 1..].iter().position(|&b| b == b')') {
                    i = open_pos + 1 + close_rel + 1;
                    continue;
                }
                // Fail-closed: drop remainder when `url(` is unclosed.
                break;
            }
        }
        let ch = css[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, blocked)
}

fn scope_root_selectors(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    while i < css.len() {
        let prev_is_ident = i > 0 && css.as_bytes()[i - 1].is_ascii_alphanumeric();
        if !prev_is_ident {
            let mut replaced = false;
            for kw in ["html", "body"] {
                if let Some(rest) = strip_ascii_prefix(&css[i..], kw) {
                    let next_is_ident = rest
                        .as_bytes()
                        .first()
                        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
                    if !next_is_ident {
                        out.push_str(".heed-mail-body");
                        i += kw.len();
                        replaced = true;
                        break;
                    }
                }
            }
            if replaced {
                continue;
            }
        }
        let ch = css[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_1X1: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R',
    ];

    fn multipart_email(html: &str, inline_part: Option<(&str, &str, &[u8])>) -> Vec<u8> {
        let boundary = "heed-test-boundary";
        let mut raw = format!(
            "From: a@example.test\r\n\
To: b@example.test\r\n\
Subject: Test\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=\"{boundary}\"\r\n\r\n\
--{boundary}\r\n\
Content-Type: text/html; charset=utf-8\r\n\r\n\
{html}\r\n"
        )
        .into_bytes();
        if let Some((cid, ctype, payload)) = inline_part {
            raw.extend_from_slice(
                format!(
                    "--{boundary}\r\n\
Content-Type: {ctype}\r\n\
Content-ID: <{cid}>\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
{}\r\n",
                    STANDARD.encode(payload)
                )
                .as_bytes(),
            );
        }
        raw.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        raw
    }

    #[test]
    fn plain_text_only_returns_none() {
        let raw = b"From: a@example.test\r\nTo: b@example.test\r\nSubject: Plain\r\n\r\nHello text";
        let rendered = render_raw_mime_html(raw);
        assert!(!rendered.has_html);
        assert!(rendered.html.is_none());
        assert_eq!(rendered.fidelity, "none");
        assert_eq!(rendered.inline_images_inlined, 0);
        assert_eq!(rendered.remote_urls_blocked, 0);
    }

    #[test]
    fn strips_scripts_events_unsafe_schemes_and_includes_inner_csp() {
        let html = r#"<script>alert(1)</script><svg><script>x</script></svg><meta http-equiv="refresh" content="0"><p onclick="evil()">hi</p><a href="&#106;avascript:alert(2)">click</a>"#;
        let rendered = render_raw_mime_html(&multipart_email(html, None));
        assert!(rendered.has_html);
        assert_eq!(rendered.fidelity, "html_sanitized");
        let doc = rendered.html.unwrap();
        assert!(doc.contains("http-equiv=\"Content-Security-Policy\""));
        assert!(doc.contains(INNER_CSP));
        assert!(!doc.contains("<script"));
        assert!(!doc.contains("alert(1)"));
        assert!(!doc.contains("<svg"));
        assert!(!doc.contains("onclick"));
        assert!(!doc.contains("javascript:"));
        assert!(doc.contains(">hi</p>"));
    }

    #[test]
    fn inlines_valid_cid_raster_image_and_rejects_disguised_bytes() {
        let good = multipart_email(
            r#"<img src="cid:logo@example.test" alt="ok">"#,
            Some(("logo@example.test", "image/png", PNG_1X1)),
        );
        let rendered = render_raw_mime_html(&good);
        assert_eq!(rendered.inline_images_inlined, 1);
        assert!(rendered.html.unwrap().contains("data:image/png;base64,"));

        let disguised = multipart_email(
            r#"<img src="cid:fake@example.test" alt="bad">"#,
            Some(("fake@example.test", "image/png", b"<html>not a png</html>")),
        );
        let rendered_bad = render_raw_mime_html(&disguised);
        assert_eq!(rendered_bad.inline_images_inlined, 0);
        assert!(!rendered_bad.html.unwrap().contains("data:image/png"));
    }

    #[test]
    fn blocks_remote_images_and_scrubs_style_urls_and_imports() {
        let html = concat!(
            r#"<style>@import url('https://evil.test/x.css'); body { background: url(https://evil.test/bg.png); }</style>"#,
            r#"<img src="https://track.example.test/pixel.png">"#,
            r#"<div style="background-image: url('https://track.example.test/div.png')">cell</div>"#,
        );
        let rendered = render_raw_mime_html(&multipart_email(html, None));
        let doc = rendered.html.unwrap();
        assert!(!doc.contains("track.example.test"));
        assert!(!doc.contains("evil.test"));
        assert!(!doc.contains("@import"));
        assert!(doc.contains(".heed-mail-body"));
        assert!(rendered.remote_urls_blocked >= 3);
    }

    #[test]
    fn handles_chinese_text_in_style_blocks_and_inline_styles() {
        let html = concat!(
            r#"<style>body { font-family: '宋体', '微软雅黑', sans-serif; color: #333; }</style>"#,
            r#"<p style="font-family:'宋体'; color:#333">软件开发日报</p>"#,
        );
        let rendered = render_raw_mime_html(&multipart_email(html, None));
        assert!(rendered.has_html);
        let doc = rendered.html.unwrap();
        assert!(doc.contains("宋体"));
        assert!(doc.contains("软件开发日报"));
        assert!(doc.contains(".heed-mail-body"));
    }

    #[test]
    fn enforces_inline_image_frame_budget_cap() {
        let mut big_png = PNG_1X1.to_vec();
        big_png.resize(MAX_SINGLE_IMAGE_BYTES + 1, 0);
        let raw = multipart_email(
            r#"<img src="cid:big@example.test" alt="big">"#,
            Some(("big@example.test", "image/png", &big_png)),
        );
        let rendered = render_raw_mime_html(&raw);
        assert_eq!(rendered.inline_images_inlined, 0);
        assert!(!rendered.html.unwrap().contains("data:image/png"));
    }

    #[test]
    fn strips_unclosed_css_url_fail_closed() {
        let html = r#"<div style="background-image: url(https://evil.test/pixel.png">x</div>"#;
        let rendered = render_raw_mime_html(&multipart_email(html, None));
        let doc = rendered.html.unwrap();
        assert!(!doc.contains("evil.test"));
        assert!(!doc.contains("url("));
        assert!(rendered.remote_urls_blocked >= 1);
    }

    #[test]
    fn decodes_semicolonless_numeric_entities_and_blocks_javascript_href() {
        let html = r#"<a href="&#106avascript:alert(1)">dec</a><a href="&#x6a avascript:alert(2)">hex</a>"#;
        let rendered = render_raw_mime_html(&multipart_email(html, None));
        let doc = rendered.html.unwrap();
        assert!(!doc.contains("javascript:"));
        assert!(!doc.contains("alert(1)"));
        assert!(!doc.contains("alert(2)"));
    }

    #[test]
    fn strips_css_escaped_at_import() {
        let html = r#"<style>@\69mport url('https://evil.test/a.css'); @\0069 mport 'https://evil.test/b.css'; @\i\m\p\o\r\t 'https://evil.test/c.css'; p { color: #111; }</style><p>ok</p>"#;
        let rendered = render_raw_mime_html(&multipart_email(html, None));
        let doc = rendered.html.unwrap();
        assert!(!doc.contains("evil.test"));
        assert!(!doc.contains("mport"));
        assert!(doc.contains("color: #111;"));
    }
}
