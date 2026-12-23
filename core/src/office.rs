//! Offline OOXML text extraction. ZIP members stay in memory; no relationship is
//! fetched, no archive path is written, and formulas/macros are never executed.
use quick_xml::{Reader, XmlVersion, events::Event};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
};
use zip::ZipArchive;

const MAX_ARCHIVE: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 2048;
const MAX_INFLATED: usize = 32 * 1024 * 1024;
const MAX_XML: usize = 4 * 1024 * 1024;
const MAX_NODES: usize = 100_000;
const MAX_DEPTH: usize = 128;
const MAX_SECTIONS: usize = 100;
const MAX_SECTION_CHARS: usize = 1024 * 1024;
const MAX_TOTAL_CHARS: usize = 8 * 1024 * 1024;
type OfficeResult<T> = Result<T, &'static str>;

#[derive(Debug, Clone)]
pub struct OfficeSection {
    pub text: String,
    pub label: String,
}
#[derive(Clone, Copy)]
enum Format {
    Docx,
    Xlsx,
    Pptx,
}
fn format(media_type: &str, filename: Option<&str>) -> Option<Format> {
    let mime = media_type.split(';').next().unwrap_or("").trim();
    if mime.eq_ignore_ascii_case(
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ) {
        return Some(Format::Docx);
    }
    if mime
        .eq_ignore_ascii_case("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet")
    {
        return Some(Format::Xlsx);
    }
    if mime.eq_ignore_ascii_case(
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ) {
        return Some(Format::Pptx);
    }
    // Filename detection is limited to generic transport types, not an override
    // for an explicitly different attachment format.
    if !mime.is_empty()
        && ![
            "application/octet-stream",
            "application/zip",
            "application/x-zip-compressed",
        ]
        .iter()
        .any(|candidate| mime.eq_ignore_ascii_case(candidate))
    {
        return None;
    }
    match filename
        .and_then(|name| name.rsplit('.').next())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("docx") => Some(Format::Docx),
        Some("xlsx") => Some(Format::Xlsx),
        Some("pptx") => Some(Format::Pptx),
        _ => None,
    }
}
pub fn is_supported(media_type: &str, filename: Option<&str>) -> bool {
    format(media_type, filename).is_some()
}

struct Package<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    names: HashMap<String, usize>,
    inflated: usize,
}
impl<'a> Package<'a> {
    fn new(bytes: &'a [u8]) -> OfficeResult<Self> {
        if bytes.len() > MAX_ARCHIVE {
            return Err("OFFICE_ARCHIVE_LIMIT");
        }
        let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| "OFFICE_INVALID_ZIP")?;
        if archive.len() > MAX_ENTRIES {
            return Err("OFFICE_ENTRY_LIMIT");
        }
        let mut names = HashMap::new();
        let mut total = 0_u64;
        for index in 0..archive.len() {
            let file = archive
                .by_index_raw(index)
                .map_err(|_| "OFFICE_INVALID_ZIP")?;
            let name = file.name().map_err(|_| "OFFICE_INVALID_ZIP")?.into_owned();
            if name.len() > 1024
                || name.contains(['\\', '\0'])
                || name.starts_with('/')
                || name.split('/').any(|component| component == "..")
            {
                return Err("OFFICE_INVALID_PATH");
            }
            if file.encrypted() {
                return Err("OFFICE_ENCRYPTED");
            }
            if file.is_symlink() {
                return Err("OFFICE_INVALID_PATH");
            }
            total = total
                .checked_add(file.size())
                .ok_or("OFFICE_INFLATED_LIMIT")?;
            if total > MAX_INFLATED as u64 {
                return Err("OFFICE_INFLATED_LIMIT");
            }
            if names.insert(name, index).is_some() {
                return Err("OFFICE_DUPLICATE_ENTRY");
            }
        }
        Ok(Self {
            archive,
            names,
            inflated: 0,
        })
    }
    fn contains(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }
    fn xml(&mut self, name: &str) -> OfficeResult<Node> {
        let index = *self.names.get(name).ok_or("OFFICE_MISSING_PART")?;
        let file = self
            .archive
            .by_index(index)
            .map_err(|_| "OFFICE_UNREADABLE_PART")?;
        if file.size() > MAX_XML as u64 {
            return Err("OFFICE_XML_LIMIT");
        }
        let mut bytes = Vec::new();
        file.take((MAX_XML + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "OFFICE_INVALID_ZIP")?;
        if bytes.len() > MAX_XML {
            return Err("OFFICE_XML_LIMIT");
        }
        self.inflated = self
            .inflated
            .checked_add(bytes.len())
            .ok_or("OFFICE_INFLATED_LIMIT")?;
        if self.inflated > MAX_INFLATED {
            return Err("OFFICE_INFLATED_LIMIT");
        }
        parse_xml(&bytes)
    }
}
#[derive(Default)]
struct Node {
    name: String,
    attributes: HashMap<String, String>,
    text: String,
    children: Vec<Node>,
}
impl Node {
    fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes.get(key).map(String::as_str)
    }
    fn relationship(&self) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key.ends_with(":id"))
            .map(|(_, value)| value.as_str())
    }
    fn visit(&self, operation: &mut impl FnMut(&Node)) {
        operation(self);
        for child in &self.children {
            child.visit(operation);
        }
    }
}
fn parse_xml(bytes: &[u8]) -> OfficeResult<Node> {
    let decoded;
    let xml = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        if !bytes.len().is_multiple_of(2) {
            return Err("OFFICE_INVALID_XML");
        }
        let little = bytes[0] == 0xff;
        let words: Vec<_> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        decoded = String::from_utf16(&words).map_err(|_| "OFFICE_INVALID_XML")?;
        decoded.as_str()
    } else {
        std::str::from_utf8(bytes).map_err(|_| "OFFICE_INVALID_XML")?
    };
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = true;
    let mut stack = vec![Node::default()];
    let mut nodes = 0;
    loop {
        match reader.read_event().map_err(|_| "OFFICE_INVALID_XML")? {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(&event, Event::Empty(_));
                let element = match event {
                    Event::Start(e) | Event::Empty(e) => e,
                    _ => unreachable!(),
                };
                nodes += 1;
                if nodes > MAX_NODES || stack.len() > MAX_DEPTH {
                    return Err("OFFICE_XML_STRUCTURE_LIMIT");
                }
                let mut node = Node {
                    name: element.local_name().into_inner().to_owned(),
                    ..Node::default()
                };
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|_| "OFFICE_INVALID_XML")?;
                    let value = attribute
                        .normalized_value(XmlVersion::Explicit1_0)
                        .map_err(|_| "OFFICE_INVALID_XML")?
                        .into_owned();
                    if node
                        .attributes
                        .insert(attribute.key.0.to_owned(), value)
                        .is_some()
                    {
                        return Err("OFFICE_INVALID_XML");
                    }
                }
                if empty {
                    stack
                        .last_mut()
                        .ok_or("OFFICE_INVALID_XML")?
                        .children
                        .push(node);
                } else {
                    stack.push(node);
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err("OFFICE_INVALID_XML");
                }
                let node = stack.pop().ok_or("OFFICE_INVALID_XML")?;
                stack
                    .last_mut()
                    .ok_or("OFFICE_INVALID_XML")?
                    .children
                    .push(node);
            }
            Event::Text(text) => stack
                .last_mut()
                .ok_or("OFFICE_INVALID_XML")?
                .text
                .push_str(&text.xml10_content()),
            Event::CData(text) => stack
                .last_mut()
                .ok_or("OFFICE_INVALID_XML")?
                .text
                .push_str(&text.xml10_content()),
            Event::GeneralRef(reference) => {
                let resolved = if let Some(c) = reference
                    .resolve_char_ref()
                    .map_err(|_| "OFFICE_INVALID_XML")?
                {
                    c
                } else {
                    match reference.as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => return Err("OFFICE_UNSUPPORTED_ENTITY"),
                    }
                };
                stack
                    .last_mut()
                    .ok_or("OFFICE_INVALID_XML")?
                    .text
                    .push(resolved);
            }
            Event::DocType(_) => return Err("OFFICE_DTD_UNSUPPORTED"),
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err("OFFICE_INVALID_XML");
    }
    let mut root = stack.pop().ok_or("OFFICE_INVALID_XML")?;
    if root.children.len() != 1 || !root.text.trim().is_empty() {
        return Err("OFFICE_INVALID_XML");
    }
    Ok(root.children.remove(0))
}
fn append(text: &mut String, value: &str) -> OfficeResult<()> {
    if text.len().saturating_add(value.len()) > MAX_SECTION_CHARS * 4 {
        return Err("OFFICE_TEXT_LIMIT");
    }
    text.push_str(value);
    Ok(())
}
fn rich_text(node: &Node) -> OfficeResult<String> {
    let mut result = String::new();
    let mut failure = None;
    node.visit(&mut |element| {
        if element.name == "t"
            && let Err(error) = append(&mut result, &element.text)
        {
            failure = Some(error);
        }
    });
    if let Some(error) = failure {
        Err(error)
    } else {
        Ok(result)
    }
}
fn document_text(node: &Node, result: &mut String) -> OfficeResult<()> {
    if node.name == "t" {
        append(result, &node.text)?;
    } else if node.name == "tab" {
        append(result, "\t")?;
    } else if matches!(node.name.as_str(), "br" | "cr") {
        append(result, "\n")?;
    }
    for child in &node.children {
        document_text(child, result)?;
    }
    if matches!(node.name.as_str(), "p" | "tr") && !result.ends_with('\n') {
        append(result, "\n")?;
    }
    if node.name == "tc" && !result.ends_with('\t') {
        append(result, "\t")?;
    }
    Ok(())
}
fn section(output: &mut Vec<OfficeSection>, text: String, label: String) -> OfficeResult<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    if output.len() >= MAX_SECTIONS {
        return Err("OFFICE_SECTION_LIMIT");
    }
    let chars = text.chars().count();
    if chars > MAX_SECTION_CHARS
        || output
            .iter()
            .map(|part| part.text.chars().count())
            .sum::<usize>()
            + chars
            > MAX_TOTAL_CHARS
    {
        return Err("OFFICE_TEXT_LIMIT");
    }
    output.push(OfficeSection {
        text,
        label: label.chars().take(256).collect(),
    });
    Ok(())
}
fn relationships(
    package: &mut Package<'_>,
    path: &str,
    base: &str,
) -> OfficeResult<HashMap<String, String>> {
    let xml = package.xml(path)?;
    let mut result = HashMap::new();
    for relation in &xml.children {
        if relation.name != "Relationship" || relation.attribute("TargetMode") == Some("External") {
            continue;
        }
        let id = relation
            .attribute("Id")
            .ok_or("OFFICE_INVALID_RELATIONSHIP")?;
        let target = relation
            .attribute("Target")
            .ok_or("OFFICE_INVALID_RELATIONSHIP")?;
        if target.contains(['\\', ':', '\0'])
            || target
                .split('/')
                .any(|component| component == ".." || component == ".")
        {
            return Err("OFFICE_INVALID_RELATIONSHIP");
        }
        let path = if target.starts_with('/') {
            target.trim_start_matches('/').to_owned()
        } else {
            format!("{base}/{target}")
        };
        if result.insert(id.to_owned(), path).is_some() {
            return Err("OFFICE_INVALID_RELATIONSHIP");
        }
    }
    Ok(result)
}
fn docx(package: &mut Package<'_>) -> OfficeResult<Vec<OfficeSection>> {
    let root = package.xml("word/document.xml")?;
    if root.name != "document" {
        return Err("OFFICE_INVALID_DOCUMENT");
    }
    let mut result = Vec::new();
    let mut text = String::new();
    document_text(&root, &mut text)?;
    section(&mut result, text, "Document".into())?;
    let mut auxiliaries: Vec<_> = package
        .names
        .keys()
        .filter(|path| {
            path.starts_with("word/")
                && path.ends_with(".xml")
                && (path.starts_with("word/header")
                    || path.starts_with("word/footer")
                    || matches!(
                        path.as_str(),
                        "word/footnotes.xml" | "word/endnotes.xml" | "word/comments.xml"
                    ))
        })
        .cloned()
        .collect();
    auxiliaries.sort();
    if auxiliaries.len() >= MAX_SECTIONS {
        return Err("OFFICE_SECTION_LIMIT");
    }
    for (ordinal, name) in auxiliaries.into_iter().enumerate() {
        let root = package.xml(&name)?;
        let mut text = String::new();
        document_text(&root, &mut text)?;
        section(&mut result, text, format!("Part {}: {name}", ordinal + 2))?;
    }
    Ok(result)
}
fn xlsx(package: &mut Package<'_>) -> OfficeResult<Vec<OfficeSection>> {
    let mut shared = Vec::new();
    if package.contains("xl/sharedStrings.xml") {
        let strings = package.xml("xl/sharedStrings.xml")?;
        for node in &strings.children {
            if node.name == "si" {
                shared.push(rich_text(node)?);
            }
        }
    }
    let workbook = package.xml("xl/workbook.xml")?;
    if workbook.name != "workbook" {
        return Err("OFFICE_INVALID_DOCUMENT");
    }
    let links = relationships(package, "xl/_rels/workbook.xml.rels", "xl")?;
    let mut sheets = Vec::new();
    workbook.visit(&mut |node| {
        if node.name == "sheet" {
            sheets.push((
                node.attribute("name").unwrap_or("Sheet").to_owned(),
                node.relationship().unwrap_or("").to_owned(),
            ));
        }
    });
    if sheets.len() > MAX_SECTIONS {
        return Err("OFFICE_SECTION_LIMIT");
    }
    let mut output = Vec::new();
    for (ordinal, (name, relationship)) in sheets.iter().enumerate() {
        let path = links
            .get(relationship)
            .ok_or("OFFICE_MISSING_RELATIONSHIP")?;
        if !path.starts_with("xl/worksheets/") {
            return Err("OFFICE_UNSUPPORTED_SHEET");
        }
        let sheet = package.xml(path)?;
        let mut text = String::new();
        let mut error = None;
        sheet.visit(&mut |cell| {
            if cell.name != "c" || error.is_some() {
                return;
            }
            let value = (|| -> OfficeResult<String> {
                if cell.attribute("t") == Some("inlineStr") {
                    return rich_text(cell);
                }
                let cached = cell
                    .children
                    .iter()
                    .find(|node| node.name == "v")
                    .map(|node| node.text.as_str())
                    .unwrap_or("");
                if cell.attribute("t") == Some("s") {
                    if cached.is_empty() {
                        return Ok(String::new());
                    }
                    let index = cached
                        .parse::<usize>()
                        .map_err(|_| "OFFICE_INVALID_SHARED_STRING")?;
                    return shared
                        .get(index)
                        .cloned()
                        .ok_or("OFFICE_INVALID_SHARED_STRING");
                }
                Ok(cached.to_owned())
            })();
            match value {
                Ok(value) if !value.is_empty() => {
                    let coordinate = cell.attribute("r").unwrap_or("?");
                    if coordinate.len() > 32 {
                        error = Some("OFFICE_INVALID_CELL");
                        return;
                    }
                    let cached_formula = if cell.children.iter().any(|node| node.name == "f") {
                        " [cached formula]"
                    } else {
                        ""
                    };
                    if let Err(e) = append(
                        &mut text,
                        &format!("{coordinate}{cached_formula}: {value}\n"),
                    ) {
                        error = Some(e);
                    }
                }
                Err(e) => error = Some(e),
                _ => {}
            }
        });
        if let Some(error) = error {
            return Err(error);
        }
        section(&mut output, text, format!("Sheet {}: {name}", ordinal + 1))?;
    }
    Ok(output)
}
fn pptx(package: &mut Package<'_>) -> OfficeResult<Vec<OfficeSection>> {
    let presentation = package.xml("ppt/presentation.xml")?;
    if presentation.name != "presentation" {
        return Err("OFFICE_INVALID_DOCUMENT");
    }
    let links = relationships(package, "ppt/_rels/presentation.xml.rels", "ppt")?;
    let mut ids = Vec::new();
    presentation.visit(&mut |node| {
        if node.name == "sldId" {
            ids.push(node.relationship().unwrap_or("").to_owned());
        }
    });
    if ids.len() > MAX_SECTIONS {
        return Err("OFFICE_SECTION_LIMIT");
    }
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    for (ordinal, id) in ids.iter().enumerate() {
        let path = links.get(id).ok_or("OFFICE_MISSING_RELATIONSHIP")?;
        if !path.starts_with("ppt/slides/") || !seen.insert(path) {
            return Err("OFFICE_INVALID_SLIDE");
        }
        let slide = package.xml(path)?;
        let mut text = String::new();
        document_text(&slide, &mut text)?;
        section(&mut output, text, format!("Slide {}", ordinal + 1))?;
    }
    Ok(output)
}
/// Supported OOXML text only. Images, charts, embedded objects, formula evaluation
/// and presentation notes are outside this extraction scope. Limits fail closed.
pub fn extract(
    bytes: &[u8],
    media_type: &str,
    filename: Option<&str>,
) -> OfficeResult<Vec<OfficeSection>> {
    let format = format(media_type, filename).ok_or("OFFICE_UNSUPPORTED_FORMAT")?;
    let mut package = Package::new(bytes)?;
    match format {
        Format::Docx => docx(&mut package),
        Format::Xlsx => xlsx(&mut package),
        Format::Pptx => pptx(&mut package),
    }
}
