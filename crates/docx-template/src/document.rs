//! Read-only logical DOCX content. No layout inference, file or network access.
use crate::{Error, Limits, Package, PartClass, classify_part, model::reject, sha256, xml};
use roxmltree::{Document, Node, NodeId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const VIEW_REVISION: &str = "docx-logical/v1";
pub const RECORD_LIMIT: usize = 64 * 1024;
pub const EXTRACTION_LIMIT: usize = 512 * 1024 * 1024;
const TEXT_CHUNK: usize = 8192;

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    // Empty struct variants enforce unknown-field rejection; unit variants do not.
    Info {},
    ExtractText {},
    Bookmarks {},
    Create {
        name: String,
        document: crate::document_create::NewDocument,
    },
    Save {
        expected_input_sha256: String,
        document_id: String,
        expected_revision: u64,
    },
    SaveAs {
        expected_input_sha256: String,
        name: String,
    },
    EditBlocks {
        expected_input_sha256: String,
        edits: Vec<crate::document_blocks::BlockEdit>,
    },
    Edit {
        expected_input_sha256: String,
        edits: Vec<crate::document_edit::TextEdit>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Property {
    pub text: String,
    pub truncated: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoryInfo {
    pub part: String,
    pub paragraphs: usize,
    pub tables: usize,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentInfo {
    pub schema_version: u16,
    pub input_sha256: String,
    pub format: String,
    pub package_parts: usize,
    pub expanded_bytes: usize,
    pub properties: BTreeMap<String, Property>,
    pub stories: Vec<StoryInfo>,
    pub story_count: usize,
    pub stories_truncated: bool,
    pub paragraphs: usize,
    pub tables: usize,
    pub limitations: BTreeMap<String, usize>,
    pub text_policy: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellLocation {
    pub table: usize,
    pub row: usize,
    pub cell: usize,
    pub column: usize,
    pub grid_span: u32,
    pub vertical_merge: Option<String>,
    pub horizontal_merge: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextRecord {
    pub part: String,
    pub paragraph: usize,
    pub annotation_id: Option<String>,
    pub table_path: Vec<CellLocation>,
    pub start_byte: u64,
    pub end_byte: u64,
    pub paragraph_complete: bool,
    pub text: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionReport {
    pub schema_version: u16,
    pub input_sha256: String,
    pub view_revision: String,
    pub records: usize,
    pub paragraphs: usize,
    pub size_bytes: usize,
    pub sha256: String,
    pub text_policy: String,
}
pub struct Extraction {
    pub report: ExtractionReport,
    pub bytes: Vec<u8>,
}

const TEXT_POLICY: &str = "Logical XML order across supported story parts; current revisions, stored field display, hidden text included, math text linearized; no rendering or external content.";

pub(crate) fn w(node: Node<'_, '_>, local: &str) -> bool {
    xml::is(node, xml::W, local) || xml::is(node, xml::STRICT_W, local)
}
pub(crate) fn attr<'a>(node: Node<'a, '_>, local: &str) -> Option<&'a str> {
    node.attribute((xml::W, local))
        .or_else(|| node.attribute((xml::STRICT_W, local)))
}
pub(crate) fn selected(node: Node<'_, '_>) -> bool {
    !node.ancestors().any(|ancestor| {
        w(ancestor, "del")
            || w(ancestor, "moveFrom")
            || xml::is(ancestor, xml::MC, "Choice")
            || (w(ancestor, "footnote") || w(ancestor, "endnote"))
                && attr(ancestor, "type").is_some_and(|v| {
                    matches!(
                        v,
                        "separator" | "continuationSeparator" | "continuationNotice"
                    )
                })
    })
}
pub(crate) fn story_root(part: &str, doc: &Document<'_>) -> Result<(), Error> {
    let expected = match part {
        "word/document.xml" => "document",
        "word/footnotes.xml" => "footnotes",
        "word/endnotes.xml" => "endnotes",
        "word/comments.xml" => "comments",
        n if n.starts_with("word/header") => "hdr",
        _ => "ftr",
    };
    if !w(doc.root_element(), expected) {
        return Err(reject("DOCUMENT_STRUCTURE", "invalid story root"));
    }
    Ok(())
}
pub(crate) fn stories(package: &Package) -> Vec<&str> {
    let mut names: Vec<_> = package
        .names()
        .filter(|name| classify_part(name) == PartClass::Core)
        .collect();
    names.sort_by_key(|name| (usize::from(*name != "word/document.xml"), *name));
    names
}
fn bounded(value: &str, limit: usize) -> Property {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    Property {
        text: value[..end].into(),
        truncated: end < value.len(),
    }
}

pub fn info(input: &[u8], limits: &Limits) -> Result<DocumentInfo, Error> {
    let package = Package::read(input, limits)?;
    let mut properties = BTreeMap::new();
    if let Some(bytes) = package.part("docProps/core.xml") {
        let doc = xml::parse("docProps/core.xml", bytes, limits)?;
        if !xml::is(
            doc.root_element(),
            "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
            "coreProperties",
        ) {
            return Err(reject("DOCUMENT_STRUCTURE", "invalid core properties root"));
        }
        for (ns, local) in [
            ("http://purl.org/dc/elements/1.1/", "title"),
            ("http://purl.org/dc/elements/1.1/", "subject"),
            ("http://purl.org/dc/elements/1.1/", "creator"),
            ("http://purl.org/dc/elements/1.1/", "description"),
            ("http://purl.org/dc/terms/", "created"),
            ("http://purl.org/dc/terms/", "modified"),
            (
                "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
                "keywords",
            ),
            (
                "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
                "lastModifiedBy",
            ),
        ] {
            let values: Vec<_> = doc
                .root_element()
                .children()
                .filter(|n| xml::is(*n, ns, local))
                .take(2)
                .collect();
            if values.len() > 1 {
                return Err(reject("DOCUMENT_STRUCTURE", "duplicate core property"));
            }
            if let Some(node) = values.first() {
                if node.children().any(|n| n.is_element()) {
                    return Err(reject("DOCUMENT_STRUCTURE", "complex core property"));
                }
                properties.insert(local.into(), bounded(node.text().unwrap_or(""), 4096));
            }
        }
    }
    let mut result = Vec::new();
    let mut story_count = 0;
    let mut paragraphs = 0;
    let mut tables = 0;
    let mut story_bytes = 0;
    let mut limitations = BTreeMap::new();
    for part in stories(&package) {
        let doc = xml::parse(part, package.part(part).expect("selected part"), limits)?;
        story_root(part, &doc)?;
        for node in doc.descendants().filter(|n| selected(*n)) {
            let code = if w(node, "altChunk") {
                Some("EXTERNAL_OR_EMBEDDED_CHUNK")
            } else if w(node, "sym") {
                Some("FONT_SYMBOLS")
            } else if xml::is(node, xml::MC, "AlternateContent")
                && !node.children().any(|n| xml::is(n, xml::MC, "Fallback"))
            {
                Some("UNSUPPORTED_ALTERNATE_CONTENT")
            } else if xml::is(node, xml::M, "t") {
                Some("MATH_LINEARIZED")
            } else {
                None
            };
            if let Some(code) = code {
                *limitations.entry(code.into()).or_insert(0) += 1;
            }
        }
        let story = StoryInfo {
            part: part.into(),
            paragraphs: doc
                .descendants()
                .filter(|n| w(*n, "p") && selected(*n))
                .count(),
            tables: doc
                .descendants()
                .filter(|n| w(*n, "tbl") && selected(*n))
                .count(),
        };
        story_count += 1;
        paragraphs += story.paragraphs;
        tables += story.tables;
        let size = serde_json::to_vec(&story)
            .map_err(|_| Error::Invariant("information serialization".into()))?
            .len()
            + 1;
        if story_bytes + size <= 24 * 1024 {
            story_bytes += size;
            result.push(story);
        }
    }
    let stories_truncated = story_count > result.len();
    let info = DocumentInfo {
        schema_version: 1,
        input_sha256: sha256(input),
        format: "docx".into(),
        package_parts: package.parts.len(),
        expanded_bytes: package.parts.values().map(Vec::len).sum(),
        properties,
        stories: result,
        story_count,
        stories_truncated,
        paragraphs,
        tables,
        limitations,
        text_policy: TEXT_POLICY.into(),
    };
    if serde_json::to_vec(&info)
        .map_err(|_| Error::Invariant("information serialization".into()))?
        .len()
        > 96 * 1024
    {
        return Err(reject(
            "DOCUMENT_INFO_LIMIT",
            "document information exceeds its byte budget",
        ));
    }
    Ok(info)
}

fn single_child<'a, 'b>(node: Node<'a, 'b>, local: &str) -> Result<Option<Node<'a, 'b>>, Error> {
    let mut children = node.children().filter(|n| w(*n, local));
    let first = children.next();
    if children.next().is_some() {
        return Err(reject("DOCUMENT_STRUCTURE", "duplicate table property"));
    }
    Ok(first)
}
fn merge(props: Option<Node<'_, '_>>, local: &str) -> Result<Option<String>, Error> {
    let node = props.map(|p| single_child(p, local)).transpose()?.flatten();
    let value = node.map(|n| attr(n, "val").unwrap_or("continue").to_owned());
    if value
        .as_deref()
        .is_some_and(|v| !matches!(v, "continue" | "restart"))
    {
        return Err(reject("DOCUMENT_STRUCTURE", "invalid cell merge"));
    }
    Ok(value)
}
fn number(node: Node<'_, '_>, local: &str, default: u32) -> Result<u32, Error> {
    let Some(child) = single_child(node, local)? else {
        return Ok(default);
    };
    attr(child, "val")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| *v <= 16384)
        .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "invalid table grid property"))
}
fn cells(doc: &Document<'_>) -> Result<HashMap<NodeId, CellLocation>, Error> {
    let mut tables = HashMap::<NodeId, (usize, usize)>::new();
    let mut rows = HashMap::<NodeId, (usize, usize, usize, usize)>::new();
    let mut output = HashMap::new();
    for node in doc.descendants().filter(|n| selected(*n)) {
        if w(node, "tbl") {
            let index = tables.len();
            tables.insert(node.id(), (index, 0));
        }
        if w(node, "tr") {
            let table = node
                .ancestors()
                .find(|n| w(*n, "tbl"))
                .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "row outside table"))?;
            let (index, next) = tables
                .get_mut(&table.id())
                .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "unknown table"))?;
            let props = single_child(node, "trPr")?;
            let before = props
                .map(|p| number(p, "gridBefore", 0))
                .transpose()?
                .unwrap_or(0) as usize;
            rows.insert(node.id(), (*index, *next, before, 0));
            *next += 1;
        }
        if w(node, "tc") {
            let row = node
                .ancestors()
                .find(|n| w(*n, "tr"))
                .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "cell outside row"))?;
            let (table, row_index, column, next_cell) = rows
                .get_mut(&row.id())
                .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "unknown row"))?;
            let props = single_child(node, "tcPr")?;
            let span = props
                .map(|p| number(p, "gridSpan", 1))
                .transpose()?
                .unwrap_or(1);
            if span == 0 {
                return Err(reject("DOCUMENT_STRUCTURE", "zero grid span"));
            }
            let vertical_merge = merge(props, "vMerge")?;
            let horizontal_merge = merge(props, "hMerge")?;
            output.insert(
                node.id(),
                CellLocation {
                    table: *table,
                    row: *row_index,
                    cell: *next_cell,
                    column: *column,
                    grid_span: span,
                    vertical_merge,
                    horizontal_merge,
                },
            );
            *next_cell += 1;
            *column = column
                .checked_add(span as usize)
                .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "table grid overflow"))?;
            if *column > 16384 {
                return Err(reject("DOCUMENT_STRUCTURE", "table grid too wide"));
            }
        }
    }
    Ok(output)
}

fn append(output: &mut Vec<u8>, record: &TextRecord) -> Result<(), Error> {
    let bytes = serde_json::to_vec(record)
        .map_err(|_| Error::Invariant("extraction serialization".into()))?;
    if bytes.len() + 1 > RECORD_LIMIT
        || output.len().saturating_add(bytes.len() + 1) > EXTRACTION_LIMIT
    {
        return Err(reject(
            "EXTRACTION_LIMIT",
            "extracted content exceeds its byte budget",
        ));
    }
    output.extend_from_slice(&bytes);
    output.push(b'\n');
    Ok(())
}

pub(crate) fn token_text<'a>(token: Node<'a, '_>) -> Option<&'a str> {
    if w(token, "t") || xml::is(token, xml::M, "t") {
        Some(token.text().unwrap_or(""))
    } else if w(token, "tab") && token.ancestors().any(|n| w(n, "r")) {
        Some("\t")
    } else if w(token, "br") || w(token, "cr") {
        Some("\n")
    } else if w(token, "noBreakHyphen") {
        Some("\u{2011}")
    } else if w(token, "softHyphen") {
        Some("\u{ad}")
    } else {
        None
    }
}

pub fn extract(input: &[u8], limits: &Limits) -> Result<Extraction, Error> {
    let package = Package::read(input, limits)?;
    let mut bytes = Vec::new();
    let mut records = 0;
    let mut paragraphs = 0;
    for part in stories(&package) {
        let doc = xml::parse(part, package.part(part).expect("selected part"), limits)?;
        story_root(part, &doc)?;
        for node in doc.descendants().filter(|n| selected(*n)) {
            if w(node, "altChunk")
                || w(node, "sym")
                || xml::is(node, xml::MC, "AlternateContent")
                    && !node.children().any(|n| xml::is(n, xml::MC, "Fallback"))
            {
                return Err(reject(
                    "EXTRACTION_UNSUPPORTED",
                    "content requires an unsupported interpretation",
                ));
            }
        }
        let cell_map = cells(&doc)?;
        for (paragraph, node) in doc
            .descendants()
            .filter(|n| w(*n, "p") && selected(*n))
            .enumerate()
        {
            paragraphs += 1;
            let mut table_path: Vec<_> = node
                .ancestors()
                .filter_map(|n| cell_map.get(&n.id()).cloned())
                .collect();
            table_path.reverse();
            let annotation = node
                .ancestors()
                .find(|n| w(*n, "footnote") || w(*n, "endnote") || w(*n, "comment"));
            let annotation_id = if let Some(annotation) = annotation {
                let id = attr(annotation, "id")
                    .filter(|id| !id.is_empty() && id.len() <= 128)
                    .ok_or_else(|| reject("DOCUMENT_STRUCTURE", "invalid annotation identity"))?;
                Some(id.into())
            } else {
                None
            };
            let mut record = TextRecord {
                part: part.into(),
                paragraph,
                annotation_id,
                table_path,
                start_byte: 0,
                end_byte: 0,
                paragraph_complete: false,
                text: String::new(),
            };
            for token in node.descendants().filter(|n| {
                n.is_element() && selected(*n) && n.ancestors().find(|a| w(*a, "p")) == Some(node)
            }) {
                let Some(text) = token_text(token) else {
                    continue;
                };
                for ch in text.chars() {
                    if record.text.len() + ch.len_utf8() > TEXT_CHUNK {
                        record.end_byte = record.start_byte + record.text.len() as u64;
                        append(&mut bytes, &record)?;
                        records += 1;
                        record.start_byte = record.end_byte;
                        record.text.clear();
                    }
                    record.text.push(ch);
                }
            }
            record.end_byte = record.start_byte + record.text.len() as u64;
            record.paragraph_complete = true;
            append(&mut bytes, &record)?;
            records += 1;
        }
    }
    let report = ExtractionReport {
        schema_version: 1,
        input_sha256: sha256(input),
        view_revision: VIEW_REVISION.into(),
        records,
        paragraphs,
        size_bytes: bytes.len(),
        sha256: sha256(&bytes),
        text_policy: TEXT_POLICY.into(),
    };
    Ok(Extraction { report, bytes })
}
