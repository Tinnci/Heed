//! Deterministic, bounded observations over immutable evidence. These are textual
//! candidates, never inferred obligations, authored statements, or mail actions.
use crate::{application::Result, error::CoreError};
use serde_json::{Value, json};
use std::collections::HashMap;

const MAX_ITEMS: usize = 128;

struct Candidate {
    start: usize,
    end: usize,
    kind: &'static str,
    normalized: Option<String>,
}
fn invalid(message: &str) -> Box<dyn std::error::Error> {
    CoreError::InvalidArgument(message.into()).into()
}
fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}
fn bounded_word(text: &[char], start: usize, end: usize) -> bool {
    (start == 0 || !word(text[start - 1])) && (end == text.len() || !word(text[end]))
}
fn matches(text: &[char], start: usize, needle: &str) -> bool {
    let pattern: Vec<_> = needle.chars().collect();
    text.get(start..start + pattern.len()).is_some_and(|slice| {
        slice
            .iter()
            .zip(pattern)
            .all(|(a, b)| a.eq_ignore_ascii_case(&b))
    })
}
fn add(
    items: &mut Vec<Candidate>,
    start: usize,
    end: usize,
    kind: &'static str,
    normalized: Option<String>,
) {
    if end > start {
        items.push(Candidate {
            start,
            end,
            kind,
            normalized,
        });
    }
}
fn dates(text: &[char], items: &mut Vec<Candidate>) {
    for start in 0..text.len() {
        if let Some(slice) = text.get(start..start + 10)
            && slice[4] == '-'
            && slice[7] == '-'
            && slice
                .iter()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
            && bounded_word(text, start, start + 10)
        {
            let number = |range: std::ops::Range<usize>| -> u32 {
                slice[range]
                    .iter()
                    .fold(0, |n, c| n * 10 + c.to_digit(10).unwrap_or(0))
            };
            let year = number(0..4);
            let month = number(5..7);
            let day = number(8..10);
            let leap =
                year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
            let maximum = match month {
                1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                4 | 6 | 9 | 11 => 30,
                2 if leap => 29,
                2 => 28,
                _ => 0,
            };
            if year != 0 && day != 0 && day <= maximum {
                add(
                    items,
                    start,
                    start + 10,
                    "date",
                    Some(slice.iter().collect()),
                );
            }
        }
        // Weekdays are explicitly partial observations. No date or timezone is inferred.
        for (day, english, chinese) in [
            (1, "Monday", ["星期一", "周一", "礼拜一"]),
            (2, "Tuesday", ["星期二", "周二", "礼拜二"]),
            (3, "Wednesday", ["星期三", "周三", "礼拜三"]),
            (4, "Thursday", ["星期四", "周四", "礼拜四"]),
            (5, "Friday", ["星期五", "周五", "礼拜五"]),
            (6, "Saturday", ["星期六", "周六", "礼拜六"]),
            (7, "Sunday", ["星期日", "周日", "礼拜日"]),
            (7, "Sunday", ["星期天", "周天", "礼拜天"]),
        ] {
            let end = start + english.len();
            if matches(text, start, english) && bounded_word(text, start, end) {
                add(items, start, end, "date", Some(format!("weekday:{day}")));
            }
            for token in chinese {
                if matches(text, start, token) {
                    add(
                        items,
                        start,
                        start + token.chars().count(),
                        "date",
                        Some(format!("weekday:{day}")),
                    );
                }
            }
        }
    }
}
// A bare dollar sign stays `$`; it does not establish USD, CAD or AUD.
fn currency(text: &[char], start: usize) -> Option<(&'static str, usize)> {
    for (token, code) in [
        ("EUR", "EUR"),
        ("USD", "USD"),
        ("CNY", "CNY"),
        ("RMB", "CNY"),
        ("€", "EUR"),
        ("$", "$"),
        ("￥", "CNY"),
        ("元", "CNY"),
    ] {
        let end = start + token.chars().count();
        if matches(text, start, token)
            && (token.len() != 3
                || !token.is_ascii()
                || ((start == 0 || !text[start - 1].is_ascii_alphabetic())
                    && (end == text.len() || !text[end].is_ascii_alphabetic())))
        {
            return Some((code, end));
        }
    }
    None
}
fn whitespace(text: &[char], mut start: usize) -> usize {
    while start < text.len()
        && text[start].is_whitespace()
        && text[start] != '\n'
        && text[start] != '\r'
    {
        start += 1;
    }
    start
}
fn number_end(text: &[char], start: usize) -> Option<usize> {
    let mut end = start;
    if text.get(end).is_some_and(|c| *c == '-' || *c == '+') {
        end += 1;
    }
    let digits_start = end;
    while end < text.len()
        && end - start < 32
        && (text[end].is_ascii_digit() || matches!(text[end], '.' | ','))
    {
        end += 1;
    }
    if end == start + 32 {
        return None;
    }
    while end > digits_start && matches!(text[end - 1], '.' | ',') {
        end -= 1;
    }
    if end == digits_start || !text[end - 1].is_ascii_digit() {
        return None;
    }
    Some(end)
}
// Normalize decimal text without binary floating-point rounding. Separators with
// three trailing digits are grouped thousands; one/two trailing digits decimals.
fn decimal(text: &[char]) -> Option<String> {
    let mut value: String = text.iter().collect();
    let negative = value.starts_with('-');
    if value.starts_with(['-', '+']) {
        value.remove(0);
    }
    let separators: Vec<_> = value
        .char_indices()
        .filter(|(_, c)| *c == '.' || *c == ',')
        .collect();
    let mut fraction = "00".to_string();
    let mut integer = value.clone();
    if let Some(&(position, separator)) = separators.last() {
        let tail = value.len() - position - 1;
        if tail == 1 || tail == 2 {
            if separators[..separators.len() - 1]
                .iter()
                .any(|(_, c)| *c == separator)
            {
                return None;
            }
            fraction = value[position + 1..].to_string();
            if tail == 1 {
                fraction.push('0');
            }
            integer = value[..position].to_string();
        } else if tail != 3 {
            return None;
        }
    }
    // Validate all grouping separators rather than silently deleting malformed groups.
    let groups: Vec<_> = integer.split(['.', ',']).collect();
    if groups
        .iter()
        .any(|g| g.is_empty() || !g.bytes().all(|c| c.is_ascii_digit()))
        || (groups.len() > 1 && (groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)))
    {
        return None;
    }
    let joined = groups.concat();
    let integer = joined.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    Some(format!(
        "{}{integer}.{fraction}",
        if negative { "-" } else { "" }
    ))
}
fn amounts(text: &[char], items: &mut Vec<Candidate>) {
    for start in 0..text.len() {
        if let Some((code, currency_end)) = currency(text, start) {
            let number_start = whitespace(text, currency_end);
            if let Some(end) = number_end(text, number_start)
                && (end == text.len() || !text[end].is_ascii_alphanumeric())
                && let Some(value) = decimal(&text[number_start..end])
            {
                add(items, start, end, "amount", Some(format!("{code} {value}")));
            }
        }
        if (start == 0
            || (!text[start - 1].is_ascii_alphanumeric()
                && !matches!(text[start - 1], '.' | ',' | '-' | '+')))
            && let Some(number_end) = number_end(text, start)
            && let Some((code, end)) = currency(text, whitespace(text, number_end))
            && let Some(value) = decimal(&text[start..number_end])
        {
            add(items, start, end, "amount", Some(format!("{code} {value}")));
        }
    }
}
fn email_character(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '@')
}
fn addresses(text: &[char], items: &mut Vec<Candidate>) {
    let mut start = 0;
    while start < text.len() {
        if !email_character(text[start]) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < text.len() && email_character(text[end]) {
            end += 1;
        }
        let mut trimmed_end = end;
        while trimmed_end > start && text[trimmed_end - 1] == '.' {
            trimmed_end -= 1;
        }
        let value: String = text[start..trimmed_end].iter().collect();
        if value.len() <= 254
            && let Some((local, domain)) = value.split_once('@')
            && !local.is_empty()
            && local.len() <= 64
            && !local.starts_with('.')
            && !local.ends_with('.')
            && !local.contains("..")
            && domain.contains('.')
            && !domain.contains('@')
            && domain.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            // Domain casing is insensitive; preserve local-part casing.
            add(
                items,
                start,
                trimmed_end,
                "email",
                Some(format!("{local}@{}", domain.to_ascii_lowercase())),
            );
        }
        start = end;
    }
    for start in 0..text.len() {
        let prefix = if matches(text, start, "https://") {
            8
        } else if matches(text, start, "http://") {
            7
        } else {
            continue;
        };
        if start != 0 && word(text[start - 1]) {
            continue;
        }
        let mut end = start + prefix;
        while end < text.len()
            && end - start <= 2048
            && !text[end].is_whitespace()
            && !matches!(
                text[end],
                '<' | '>' | '"' | '\'' | '。' | '，' | '！' | '？'
            )
        {
            end += 1;
        }
        while end > start + prefix
            && matches!(text[end - 1], '.' | ',' | ';' | ':' | ')' | ']' | '}')
        {
            end -= 1;
        }
        if end <= start + prefix || end - start > 2048 {
            continue;
        }
        let host: String = text[start + prefix..end]
            .iter()
            .take_while(|c| !matches!(c, '/' | '?' | '#'))
            .collect();
        if host.is_empty() || host.chars().any(|c| c.is_control()) {
            continue;
        }
        add(
            items,
            start,
            end,
            "url",
            Some(text[start..end].iter().collect()),
        );
    }
}
fn actions(text: &[char], items: &mut Vec<Candidate>) {
    let mut start = 0;
    for end in 0..=text.len() {
        if end != text.len()
            && !(text[end] == '.' && text.get(end + 1).is_none_or(|c| c.is_whitespace()))
            && !matches!(text[end], '\n' | '\r' | '!' | '?' | '。' | '！' | '？')
        {
            continue;
        }
        let mut left = start;
        let mut right = end;
        while left < right && text[left].is_whitespace() {
            left += 1;
        }
        while right > left && text[right - 1].is_whitespace() {
            right -= 1;
        }
        if right > left && right - left <= 512 {
            let value: String = text[left..right].iter().collect();
            let lower = value.to_lowercase();
            let explicit = [
                "i will",
                "we will",
                "i'll",
                "we'll",
                "please",
                "could you",
                "por favor",
                "me comprometo",
                "enviaré",
                "vamos a",
                "merci de",
                "je vais",
                "nous allons",
                "bitte",
                "ich werde",
                "wir werden",
            ]
            .iter()
            .any(|needle| {
                lower.match_indices(needle).any(|(position, _)| {
                    let before = lower[..position].chars().next_back();
                    let after = lower[position + needle.len()..].chars().next();
                    before.is_none_or(|c| !word(c)) && after.is_none_or(|c| !word(c))
                })
            }) || ["请", "我会", "我们会", "承诺", "需要您"]
                .iter()
                .any(|needle| value.contains(needle));
            if explicit {
                add(items, left, right, "action_candidate", None);
            }
        }
        start = end + 1;
    }
}
fn attribution(passage: &Value, start: usize, end: usize) -> &'static str {
    let mut signature = false;
    if let Some(sections) = passage["sections"].as_array() {
        for section in sections {
            let left = section["start"].as_u64().unwrap_or(u64::MAX) as usize;
            let right = section["end"].as_u64().unwrap_or(0) as usize;
            if left < end && right > start {
                if section["kind"] == "quoted_line" {
                    return "quoted";
                }
                signature |= section["kind"] == "signature_candidate";
            }
        }
    }
    if signature {
        "signature_candidate"
    } else {
        "unclassified"
    }
}

/// Observe only text actually present in a bounded canonical evidence packet.
/// Output locators use Unicode codepoints in the original immutable document.
pub fn extract(packet: &Value) -> Result<Value> {
    if packet["schema_version"] != "1.0"
        || packet["source_trust"] != "untrusted"
        || !packet["coverage"].is_object()
    {
        return Err(invalid("expected a canonical untrusted evidence packet"));
    }
    let entry = packet["entry_id"]
        .as_str()
        .ok_or_else(|| invalid("missing entry_id"))?;
    let packet_id = packet["packet_id"]
        .as_str()
        .ok_or_else(|| invalid("missing packet_id"))?;
    let passages = packet["passages"]
        .as_array()
        .ok_or_else(|| invalid("missing evidence passages"))?;
    if passages.len() > 16 {
        return Err(invalid("too many evidence passages"));
    }
    let mut items: Vec<Value> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut total_chars = 0;
    let mut truncated = false;
    for passage in passages {
        let text = passage["text"]
            .as_str()
            .ok_or_else(|| invalid("missing passage text"))?;
        let chars: Vec<_> = text.chars().collect();
        total_chars += chars.len();
        let passage_id = passage["id"]
            .as_str()
            .ok_or_else(|| invalid("missing passage id"))?;
        let document = passage["document_id"]
            .as_str()
            .ok_or_else(|| invalid("missing document id"))?;
        let offset = passage["locator"]["start"]
            .as_u64()
            .ok_or_else(|| invalid("invalid passage start"))?;
        let end = passage["locator"]["end"]
            .as_u64()
            .ok_or_else(|| invalid("invalid passage end"))?;
        if chars.len() > 1500
            || total_chars > 24_000
            || end.checked_sub(offset) != Some(chars.len() as u64)
            || passage["locator"]["unit"] != "unicode_codepoint"
            || passage["locator"]["document_id"] != document
            || passage["text_sha256"] != crate::content::digest(text.as_bytes())
        {
            return Err(invalid(
                "invalid bounded passage text, digest or coordinates",
            ));
        }
        let mut candidates = Vec::new();
        dates(&chars, &mut candidates);
        amounts(&chars, &mut candidates);
        addresses(&chars, &mut candidates);
        actions(&chars, &mut candidates);
        candidates.sort_by(|a, b| (a.start, a.end, a.kind).cmp(&(b.start, b.end, b.kind)));
        for candidate in candidates {
            let start = offset + candidate.start as u64;
            let end = offset + candidate.end as u64;
            let value: String = chars[candidate.start..candidate.end].iter().collect();
            let id = crate::content::digest(&serde_json::to_vec(&json!([
                packet_id,
                packet["source_version"],
                document,
                candidate.kind,
                start,
                end,
                value
            ]))?);
            let attribution = attribution(passage, start as usize, end as usize);
            if let Some(&index) = seen.get(&id) {
                if let Some(citations) = items[index]["citations"].as_array_mut()
                    && !citations.iter().any(|citation| citation == passage_id)
                {
                    citations.push(json!(passage_id));
                }
                if attribution == "quoted"
                    || (attribution == "signature_candidate"
                        && items[index]["attribution"] == "unclassified")
                {
                    items[index]["attribution"] = json!(attribution);
                }
                continue;
            }
            if items.len() == MAX_ITEMS {
                truncated = true;
                continue;
            }
            seen.insert(id.clone(), items.len());
            let mut locator =
                json!({"document_id":document,"unit":"unicode_codepoint","start":start,"end":end});
            if let Some(label) = passage["locator"]["section_label"].as_str() {
                locator["section_label"] = json!(label);
            }
            if let Some(page) = passage["locator"]["page_number"]
                .as_u64()
                .filter(|page| *page > 0)
            {
                locator["page_number"] = json!(page);
            }
            items.push(json!({"id":id,"kind":candidate.kind,"text":value,"normalized":candidate.normalized,"attribution":attribution,"citations":[passage_id],"locator":locator}));
        }
    }
    Ok(
        json!({"schema_version":"1.0","entry_id":entry,"source_version":packet["source_version"],"packet_id":packet_id,"items":items,"items_truncated":truncated,"coverage":packet["coverage"]}),
    )
}
