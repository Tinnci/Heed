//! Immutable MIME-derived facts. No network, filesystem paths from mail, or database access.
use crate::{application::Result, error::CoreError};
use mail_parser::{Message, MessageParser, MimeHeaders, PartType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PARSER_VERSION: i64 = 3;
pub const MAX_MIME_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_DECODED_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_DOCUMENT_CHARS: usize = 1024 * 1024;
pub const MAX_DOCUMENT_TOTAL: usize = 8 * 1024 * 1024;
pub const MAX_PARTS: usize = 512;
pub const MAX_DEPTH: usize = 16;
pub const CHUNK_CHARS: usize = 1000;
pub const CHUNK_OVERLAP: usize = 100;
pub const MAX_CHUNKS: usize = 10000;

pub fn validate_range(offset: usize, count: usize, max: usize, version: Option<i64>) -> Result<()> {
    if offset > i32::MAX as usize || count == 0 || count > max || version.is_some_and(|v| v < 1) {
        return Err(
            CoreError::InvalidArgument("invalid chunk range or source version".into()).into(),
        );
    }
    Ok(())
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn stable_id(parts: &[&str]) -> String {
    digest(&serde_json::to_vec(parts).expect("string tuple"))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ParsedContent {
    pub source_id: String,
    pub parser_version: i64,
    pub normalized_body: String,
    pub parts: Vec<MimePart>,
    pub attachments: Vec<Attachment>,
    pub documents: Vec<Document>,
    pub chunks: Vec<Chunk>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct MimePart {
    pub key: String,
    pub parent: Option<String>,
    pub media_type: String,
    pub filename: Option<String>,
    pub disposition: Option<String>,
    pub content_id: Option<String>,
    pub offset_space: String,
    pub raw_start: u32,
    pub raw_end: u32,
    pub decoded_bytes: usize,
    pub decoded_sha256: String,
    pub encoding_problem: bool,
    pub extraction: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub part_key: String,
    pub sha256: String,
    #[serde(with = "base64_bytes")]
    pub bytes: Vec<u8>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub part_key: String,
    pub kind: String,
    pub text: String,
    pub total_chars: usize,
    pub truncated: bool,
    #[serde(default)]
    pub page_number: Option<u32>,
    #[serde(default)]
    pub section_label: Option<String>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Chunk {
    pub id: String,
    pub document_id: String,
    pub ordinal: usize,
    pub start: usize,
    pub end: usize,
    pub text: String,
}
mod base64_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(d)?)
            .map_err(serde::de::Error::custom)
    }
}

pub fn parse(raw: &[u8]) -> Result<ParsedContent> {
    if raw.len() > MAX_MIME_BYTES {
        return Err(CoreError::ContentTooLarge.into());
    }
    let message = MessageParser::default()
        .parse(raw)
        .ok_or(CoreError::ParseFailed)?;
    let mut parsed = ParsedContent {
        source_id: digest(raw),
        parser_version: PARSER_VERSION,
        normalized_body: message.body_text(0).unwrap_or_default().into_owned(),
        parts: vec![],
        attachments: vec![],
        documents: vec![],
        chunks: vec![],
    };
    let mut budget = Budget {
        decoded: 0,
        documents: 0,
    };
    walk(
        &message,
        0,
        "0".into(),
        None,
        "raw_mime",
        false,
        0,
        &mut budget,
        &mut parsed,
    )?;
    Ok(parsed)
}
struct Budget {
    decoded: usize,
    documents: usize,
}
fn short(value: Option<&str>) -> Option<String> {
    value.map(|s| s.chars().take(512).collect())
}
#[allow(clippy::too_many_arguments)]
fn walk(
    message: &Message<'_>,
    index: usize,
    key: String,
    parent: Option<String>,
    space: &str,
    inherited_attachment: bool,
    depth: usize,
    budget: &mut Budget,
    output: &mut ParsedContent,
) -> Result<()> {
    if depth > MAX_DEPTH || output.parts.len() >= MAX_PARTS {
        return Err(CoreError::ContentTooLarge.into());
    }
    let part = message.parts.get(index).ok_or(CoreError::ParseFailed)?;
    let bytes = part.contents();
    budget.decoded = budget
        .decoded
        .checked_add(bytes.len())
        .ok_or(CoreError::ContentTooLarge)?;
    if budget.decoded > MAX_DECODED_BYTES {
        return Err(CoreError::ContentTooLarge.into());
    }
    let filename = short(part.attachment_name());
    let disposition = short(part.content_disposition().map(|v| v.c_type.as_ref()));
    let attachment = filename.is_some()
        || disposition
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("attachment"))
        || message.attachments.contains(&(index as u32));
    let media_type = part
        .content_type()
        .map(|v| {
            format!(
                "{}/{}",
                v.c_type,
                v.c_subtype.as_deref().unwrap_or("octet-stream")
            )
        })
        .unwrap_or_else(|| {
            match part.body {
                PartType::Text(_) => "text/plain",
                PartType::Html(_) => "text/html",
                PartType::Message(_) => "message/rfc822",
                PartType::Multipart(_) => "multipart/mixed",
                _ => "application/octet-stream",
            }
            .into()
        })
        .to_ascii_lowercase();
    let checksum = digest(bytes);
    if attachment && !matches!(part.body, PartType::Multipart(_)) {
        output.attachments.push(Attachment {
            id: stable_id(&[
                &output.source_id,
                &PARSER_VERSION.to_string(),
                &key,
                "attachment",
            ]),
            part_key: key.to_owned(),
            sha256: checksum.clone(),
            bytes: bytes.to_vec(),
        });
    }
    let text = match &part.body {
        PartType::Text(text) if media_type.starts_with("text/") => Some(text.to_string()),
        PartType::Html(text) => Some(mail_parser::decoders::html::html_to_text(text)),
        _ => None,
    };
    let mut extraction = if text.is_some() {
        "extracted"
    } else if matches!(part.body, PartType::Multipart(_) | PartType::Message(_)) {
        "container"
    } else {
        "unsupported"
    };
    if part.is_encoding_problem {
        extraction = "encoding_problem";
    }
    if let Some(text) = text.filter(|_| !part.is_encoding_problem) {
        if add_document(
            output,
            budget,
            &key,
            text,
            if attachment || inherited_attachment {
                "attachment_text"
            } else {
                "body"
            },
            None,
            None,
        )? {
            extraction = "truncated";
        }
    } else if !part.is_encoding_problem
        && (media_type == "application/pdf" || bytes.starts_with(b"%PDF-"))
    {
        match pdf_pages(bytes) {
            Ok(pages) => {
                extraction = if pages.iter().all(|p| p.trim().is_empty()) {
                    "no_text"
                } else {
                    "extracted"
                };
                for (index, text) in pages.into_iter().enumerate() {
                    if add_document(
                        output,
                        budget,
                        &key,
                        text,
                        "attachment_text",
                        Some(index as u32 + 1),
                        None,
                    )? {
                        extraction = "truncated";
                    }
                }
            }
            Err(state) => extraction = state,
        }
    }
    if !part.is_encoding_problem && crate::office::is_supported(&media_type, filename.as_deref()) {
        let sections = if crate::worker_sandbox::active() {
            crate::office::extract(bytes, &media_type, filename.as_deref())
        } else {
            Err("unavailable")
        };
        match sections {
            Ok(sections) => {
                extraction = if sections.iter().all(|s| s.text.trim().is_empty()) {
                    "no_text"
                } else {
                    "extracted"
                };
                for section in sections {
                    if add_document(
                        output,
                        budget,
                        &key,
                        section.text,
                        "attachment_text",
                        None,
                        Some(section.label),
                    )? {
                        extraction = "truncated";
                    }
                }
            }
            Err(state) => extraction = state,
        }
    }
    output.parts.push(MimePart {
        key: key.clone(),
        parent,
        media_type,
        filename,
        disposition,
        content_id: short(part.content_id()),
        offset_space: space.into(),
        raw_start: part.offset_body,
        raw_end: part.offset_end,
        decoded_bytes: bytes.len(),
        decoded_sha256: checksum,
        encoding_problem: part.is_encoding_problem,
        extraction: extraction.into(),
    });
    match &part.body {
        PartType::Multipart(children) => {
            for (position, child) in children.iter().enumerate() {
                let child_key = if key == "0" {
                    (position + 1).to_string()
                } else {
                    format!("{key}.{}", position + 1)
                };
                walk(
                    message,
                    *child as usize,
                    child_key,
                    Some(key.clone()),
                    space,
                    inherited_attachment || attachment,
                    depth + 1,
                    budget,
                    output,
                )?;
            }
        }
        PartType::Message(nested) => walk(
            nested,
            0,
            format!("{key}.message"),
            Some(key.clone()),
            &format!("decoded_part:{key}"),
            true,
            depth + 1,
            budget,
            output,
        )?,
        _ => (),
    }
    Ok(())
}

fn add_document(
    output: &mut ParsedContent,
    budget: &mut Budget,
    key: &str,
    text: String,
    kind: &str,
    page_number: Option<u32>,
    section_label: Option<String>,
) -> Result<bool> {
    if output.documents.len() >= 512 {
        return Err(CoreError::ContentTooLarge.into());
    }
    let total = text.chars().count();
    let remaining = MAX_DOCUMENT_TOTAL.saturating_sub(budget.documents);
    let limited: String = text
        .chars()
        .take(MAX_DOCUMENT_CHARS.min(remaining))
        .collect();
    let count = limited.chars().count();
    budget.documents += count;
    let document_id = stable_id(&[
        &output.source_id,
        &PARSER_VERSION.to_string(),
        key,
        "text-v3",
        section_label.as_deref().unwrap_or(""),
        &page_number.map_or_else(|| "body".into(), |n| n.to_string()),
    ]);
    if count < total {
        // Report the limit through the caller.
    }
    let chars: Vec<char> = limited.chars().collect();
    let mut start = 0;
    while start < chars.len() {
        if output.chunks.len() >= MAX_CHUNKS {
            return Err(CoreError::ContentTooLarge.into());
        }
        let end = (start + CHUNK_CHARS).min(chars.len());
        let id = stable_id(&[&document_id, &start.to_string(), &end.to_string()]);
        output.chunks.push(Chunk {
            id,
            document_id: document_id.clone(),
            ordinal: start / (CHUNK_CHARS - CHUNK_OVERLAP),
            start,
            end,
            text: chars[start..end].iter().collect(),
        });
        if end == chars.len() {
            break;
        }
        start = end - CHUNK_OVERLAP;
    }
    output.documents.push(Document {
        id: document_id,
        part_key: key.to_owned(),
        kind: kind.into(),
        text: limited,
        total_chars: total,
        truncated: count < total,
        page_number,
        section_label,
    });
    Ok(count < total)
}

fn pdf_pages(bytes: &[u8]) -> std::result::Result<Vec<String>, &'static str> {
    if !crate::worker_sandbox::active() {
        return Err("unavailable");
    }
    if !bytes.starts_with(b"%PDF-") {
        return Err("failed");
    }
    if bytes.len() > 8 * 1024 * 1024 {
        return Err("too_large");
    }
    #[cfg(target_os = "linux")]
    {
        std::panic::catch_unwind(|| {
            let doc = pdf_extract::Document::load_mem(bytes).map_err(|_| "failed")?;
            if doc.is_encrypted() {
                return Err("encrypted");
            }
            if doc.get_pages().len() > 100 {
                return Err("too_large");
            }
            pdf_extract::extract_text_from_mem_by_pages(bytes).map_err(|_| "failed")
        })
        .unwrap_or(Err("failed"))
    }
    #[cfg(not(target_os = "linux"))]
    Err("unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multipart_attachment_bytes_paths_html_and_unicode_chunk_locators_are_stable() {
        let raw = b"MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/html\r\n\r\n<b>hello</b><img src='https://example.invalid/pixel'>\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=../../notes.txt\r\nContent-Transfer-Encoding: base64\r\n\r\n5L2g5aW98J+Zgg==\r\n--x--\r\n";
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.attachments[0].bytes, "你好🙂".as_bytes());
        assert_eq!(
            parsed
                .parts
                .iter()
                .find(|p| p.key == "2")
                .unwrap()
                .filename
                .as_deref(),
            Some("../../notes.txt")
        );
        assert_eq!(
            parsed
                .documents
                .iter()
                .find(|d| d.part_key == "2")
                .unwrap()
                .kind,
            "attachment_text"
        );
        assert!(!parsed.normalized_body.contains("<img"));
        assert_eq!(
            serde_json::to_value(&parsed).unwrap(),
            serde_json::to_value(parse(raw).unwrap()).unwrap()
        );
        let long = parse(
            format!(
                "Content-Type: text/plain; charset=utf-8\r\n\r\n{}",
                "🙂中a".repeat(800)
            )
            .as_bytes(),
        )
        .unwrap();
        let text: Vec<char> = long.documents[0].text.chars().collect();
        for chunk in &long.chunks {
            assert_eq!(
                chunk.text,
                text[chunk.start..chunk.end].iter().collect::<String>()
            );
        }
        assert_eq!(long.chunks[1].start, 900);
    }
}
