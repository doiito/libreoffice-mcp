//! Atomic structural DOCX editing, with all coordinates bound to original input.
use crate::{
    ChangeKind, Error, Limits, Package, PartClass, bookmarks, classify_part, document,
    document_create::{self, Block},
    document_fragment,
    model::reject,
    patch::{self, Patch},
    sha256, xml,
};
use roxmltree::Node;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Paragraph { part: String, paragraph: usize },
    Table { part: String, table: usize },
    Bookmark { part: String, name: String },
}
impl Target {
    pub fn part(&self) -> &str {
        match self {
            Self::Paragraph { part, .. }
            | Self::Table { part, .. }
            | Self::Bookmark { part, .. } => part,
        }
    }
    fn block_name(&self) -> Option<&str> {
        match self {
            Self::Paragraph { .. } => Some("p"),
            Self::Table { .. } => Some("tbl"),
            Self::Bookmark { .. } => None,
        }
    }
    fn index(&self) -> Option<usize> {
        match self {
            Self::Paragraph { paragraph, .. } => Some(*paragraph),
            Self::Table { table, .. } => Some(*table),
            Self::Bookmark { .. } => None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    Before,
    After,
    Replace,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockEdit {
    pub target: Target,
    pub expected_text: String,
    pub position: Position,
    pub blocks: Vec<Block>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedBlockEdit {
    pub index: usize,
    pub target: Target,
    pub position: Position,
    pub expected_text_sha256: String,
    pub blocks_sha256: String,
    pub source_block_sha256: String,
    pub inserted_blocks: usize,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartDigest {
    pub before: String,
    pub after: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockEditReport {
    pub schema_version: u16,
    pub input_sha256: String,
    pub output_sha256: String,
    pub size_bytes: usize,
    pub edits: Vec<AppliedBlockEdit>,
    pub changed_parts: BTreeMap<String, PartDigest>,
}
pub struct BlockEditOutput {
    pub report: BlockEditReport,
    pub bytes: Vec<u8>,
}
fn unsupported(message: &str) -> Error {
    reject("EDIT_UNSUPPORTED", message)
}
fn conflict(message: &str) -> Error {
    reject("DOCUMENT_CONFLICT", message)
}
pub fn validate_request(expected_sha256: &str, edits: &[BlockEdit]) -> Result<(), Error> {
    if expected_sha256.len() != 64
        || !expected_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || edits.is_empty()
        || edits.len() > 64
    {
        return Err(Error::Value("invalid input SHA or block edit count".into()));
    }
    let mut expected = 0usize;
    for edit in edits {
        if edit.target.part().len() > 240 || classify_part(edit.target.part()) != PartClass::Core {
            return Err(Error::Value("invalid structural edit story".into()));
        }
        if let Target::Bookmark { name, .. } = &edit.target {
            if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err(Error::Value("invalid structural bookmark name".into()));
            }
            if !matches!(edit.position, Position::Replace) || edit.blocks.is_empty() {
                return Err(Error::Value(
                    "structural bookmark edits require nonempty replacement blocks".into(),
                ));
            }
        }
        if !matches!(edit.position, Position::Replace) && edit.blocks.is_empty() {
            return Err(Error::Value("insertion requires at least one block".into()));
        }
        xml::validate_value(&edit.expected_text)?;
        expected = expected.saturating_add(edit.expected_text.len());
        if expected > 128 * 1024 {
            return Err(Error::Value("expected text exceeds 128KiB".into()));
        }
    }
    document_create::validate_fragments(edits.iter().map(|e| e.blocks.as_slice()))?;
    if serde_json::to_vec(edits)
        .map_err(|_| Error::Value("block edit serialization".into()))?
        .len()
        > 4 * 1024 * 1024
    {
        return Err(Error::Value("block edit request exceeds 4MiB".into()));
    }
    Ok(())
}
/// Includes the same selected tokens/paragraph order as the read-only extractor.
fn text(node: Node<'_, '_>) -> String {
    let paragraphs: Vec<_> = if xml::is(node, xml::W, "p") {
        vec![node]
    } else {
        node.descendants()
            .filter(|n| xml::is(*n, xml::W, "p") && document::selected(*n))
            .collect()
    };
    paragraphs
        .into_iter()
        .map(|p| {
            p.descendants()
                .filter(|n| {
                    document::selected(*n)
                        && n.ancestors().find(|a| document::w(*a, "p")) == Some(p)
                })
                .filter_map(document::token_text)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn container(node: Node<'_, '_>) -> bool {
    ["body", "hdr", "ftr", "tc"]
        .iter()
        .any(|local| xml::is(node, xml::W, local))
}
fn removable(node: Node<'_, '_>) -> bool {
    !node.descendants().any(|n| {
        n.is_element()
            && ([
                "sectPr",
                "proofErr",
                "subDoc",
                "contentPart",
                "sym",
                "bookmarkStart",
                "bookmarkEnd",
                "permStart",
                "permEnd",
                "commentReference",
                "footnoteReference",
                "endnoteReference",
                "fldChar",
                "instrText",
                "fldSimple",
                "sdt",
                "customXml",
                "hyperlink",
                "drawing",
                "pict",
                "object",
                "altChunk",
                "ins",
                "del",
                "moveFrom",
                "moveTo",
                "oMath",
                "oMathPara",
            ]
            .iter()
            .any(|name| document::w(n, name))
                || n.tag_name().name().contains("Range")
                || n.tag_name().name().ends_with("PrChange")
                || n.tag_name().namespace() == Some(xml::MC)
                || (n.tag_name().namespace() == Some(xml::M)
                    && matches!(n.tag_name().name(), "oMath" | "oMathPara")))
    })
}
fn marker(node: Node<'_, '_>) -> Option<(String, bool)> {
    if node.tag_name().namespace() != Some(xml::W) {
        return None;
    }
    let name = node.tag_name().name();
    let (kind, start) = match name {
        "bookmarkStart" => ("bookmark", true),
        "bookmarkEnd" => ("bookmark", false),
        "permStart" => ("perm", true),
        "permEnd" => ("perm", false),
        _ if name.ends_with("RangeStart") => (name.strip_suffix("Start")?, true),
        _ if name.ends_with("RangeEnd") => (name.strip_suffix("End")?, false),
        _ => return None,
    };
    Some((kind.into(), start))
}
fn intervals(doc: &roxmltree::Document<'_>) -> Result<Vec<Range<usize>>, Error> {
    let mut open = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut proofing = BTreeMap::<&str, Vec<usize>>::new();
    let mut ranges = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        if xml::is(node, xml::W, "proofErr") {
            let (kind, start) = match document::attr(node, "type") {
                Some("spellStart") => ("spell", true),
                Some("spellEnd") => ("spell", false),
                Some("gramStart") => ("gram", true),
                Some("gramEnd") => ("gram", false),
                _ => return Err(unsupported("invalid proofing range type")),
            };
            let stack = proofing.entry(kind).or_default();
            if start {
                stack.push(node.range().end)
            } else {
                let begin = stack
                    .pop()
                    .ok_or_else(|| unsupported("unpaired proofing end"))?;
                ranges.push(begin..node.range().start);
            }
        }
        if let Some((kind, start)) = marker(node) {
            let id = document::attr(node, "id")
                .ok_or_else(|| unsupported("range marker has no identity"))?;
            let id = id
                .parse::<i64>()
                .map_err(|_| unsupported("range identity is not a bounded decimal"))?
                .to_string();
            let key = (kind, id);
            if start {
                if !seen.insert(key.clone()) {
                    return Err(unsupported("duplicate range identity"));
                }
                open.insert(key, node.range().end);
            } else {
                let begin = open
                    .remove(&key)
                    .ok_or_else(|| unsupported("unpaired range end"))?;
                ranges.push(begin..node.range().start);
            }
        }
    }
    if !open.is_empty() || proofing.values().any(|v| !v.is_empty()) {
        return Err(unsupported("unpaired range start"));
    }
    Ok(ranges)
}
fn clashes(a: &Range<usize>, b: &Range<usize>) -> bool {
    if a.is_empty() || b.is_empty() {
        a.start <= b.end && b.start <= a.end
    } else {
        a.start < b.end && b.start < a.end
    }
}
fn shifted(offset: usize, patches: &[Patch]) -> Result<usize, Error> {
    patches
        .iter()
        .filter(|p| p.range.end <= offset)
        .try_fold(offset, |value, p| {
            value
                .checked_sub(p.range.len())
                .and_then(|n| n.checked_add(p.replacement.len()))
                .ok_or_else(|| reject("OUTPUT_SIZE", "block offset overflow"))
        })
}
fn validate_container(node: Node<'_, '_>) -> Result<(), Error> {
    let blocks: Vec<_> = node
        .children()
        .filter(|n| {
            n.is_element()
                && ![
                    "tcPr",
                    "sectPr",
                    "bookmarkStart",
                    "bookmarkEnd",
                    "permStart",
                    "permEnd",
                ]
                .iter()
                .any(|s| xml::is(*n, xml::W, s))
        })
        .collect();
    if blocks.is_empty()
        || xml::is(node, xml::W, "tc") && !blocks.last().is_some_and(|n| xml::is(*n, xml::W, "p"))
    {
        return Err(unsupported(
            "edited container requires content and a cell must end with a paragraph",
        ));
    }
    Ok(())
}

fn paragraph_inner_end(source: &str, paragraph: Node<'_, '_>) -> Result<usize, Error> {
    source[paragraph.range()]
        .rfind("</")
        .map(|offset| paragraph.range().start + offset)
        .ok_or_else(|| unsupported("structural bookmark boundary paragraph is self-closing"))
}

fn paragraph_content_start(source: &str, paragraph: Node<'_, '_>) -> Result<usize, Error> {
    let opening_end = source[paragraph.range()]
        .find('>')
        .map(|offset| paragraph.range().start + offset + 1)
        .ok_or_else(|| Error::Invariant("paragraph opening tag has no end".into()))?;
    Ok(paragraph
        .children()
        .find(|node| xml::is(*node, xml::W, "pPr"))
        .map_or(opening_end, |properties| properties.range().end))
}

/// Logical text between two structural bookmark markers. Paragraph ordering and
/// token selection deliberately match document extraction. Empty boundary
/// segments remain visible as empty LF-delimited fields.
fn bookmark_text(doc: &roxmltree::Document<'_>, range: &Range<usize>) -> String {
    doc.descendants()
        .filter(|node| {
            xml::is(*node, xml::W, "p")
                && document::selected(*node)
                && node.range().start < range.end
                && range.start < node.range().end
        })
        .map(|paragraph| {
            paragraph
                .descendants()
                .filter(|node| {
                    node.is_element()
                        && document::selected(*node)
                        && node.range().start >= range.start
                        && node.range().end <= range.end
                        && node.ancestors().find(|parent| document::w(*parent, "p"))
                            == Some(paragraph)
                })
                .filter_map(document::token_text)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn structural_bookmark_children<'a, 'input>(
    parent: Node<'a, 'input>,
    start_paragraph: Node<'a, 'input>,
    end_paragraph: Node<'a, 'input>,
) -> Result<Vec<Node<'a, 'input>>, Error> {
    let mut inside = false;
    let mut found_end = false;
    let mut blocks = Vec::new();
    for child in parent.children() {
        if child == start_paragraph {
            inside = true;
            continue;
        }
        if child == end_paragraph {
            found_end = inside;
            break;
        }
        if !inside {
            continue;
        }
        if child.is_text() && child.text().is_some_and(|value| value.trim().is_empty()) {
            continue;
        }
        if child.is_comment() {
            continue;
        }
        if !child.is_element()
            || !document::selected(child)
            || !(xml::is(child, xml::W, "p") || xml::is(child, xml::W, "tbl"))
            || !removable(child)
        {
            return Err(unsupported(
                "structural bookmark contains an unsafe or non-block sibling",
            ));
        }
        blocks.push(child);
    }
    if !found_end {
        return Err(unsupported(
            "structural bookmark boundaries are not ordered siblings",
        ));
    }
    Ok(blocks)
}

pub fn edit(
    input: &[u8],
    expected_sha256: &str,
    edits: &[BlockEdit],
    limits: &Limits,
) -> Result<BlockEditOutput, Error> {
    validate_request(expected_sha256, edits)?;
    if sha256(input) != expected_sha256 {
        return Err(conflict("input SHA precondition failed"));
    }
    let original = Package::read(input, limits)?;
    if crate::document_edit::protected(&original, limits)? {
        return Err(unsupported("protected document structure cannot be edited"));
    }
    let mut modified = original.clone();
    let (styles, lists) = edits.iter().fold((false, false), |(s, l), edit| {
        let (a, b) = document_fragment::requirements(&edit.blocks);
        (s || a, l || b)
    });
    let fragment = document_fragment::Context::new(&original, styles, lists, limits)?;
    let mut report = BlockEditReport {
        schema_version: 1,
        input_sha256: expected_sha256.into(),
        output_sha256: String::new(),
        size_bytes: 0,
        edits: Vec::new(),
        changed_parts: BTreeMap::new(),
    };
    let mut grouped = BTreeMap::<&str, Vec<(usize, &BlockEdit)>>::new();
    for (i, edit) in edits.iter().enumerate() {
        grouped
            .entry(edit.target.part())
            .or_default()
            .push((i, edit));
    }
    for (part, requests) in grouped {
        let bytes = original
            .part(part)
            .ok_or_else(|| conflict("target story does not exist"))?;
        let source =
            std::str::from_utf8(bytes).map_err(|_| Error::Invariant("validated UTF8".into()))?;
        let doc = xml::parse(part, bytes, limits)?;
        document::story_root(part, &doc)?;
        let ranges = intervals(&doc)?;
        let paragraphs: Vec<_> = doc
            .descendants()
            .filter(|n| xml::is(*n, xml::W, "p") && document::selected(*n))
            .collect();
        let tables: Vec<_> = doc
            .descendants()
            .filter(|n| xml::is(*n, xml::W, "tbl") && document::selected(*n))
            .collect();
        let indexed_bookmarks = bookmarks::index(part, &doc, limits.max_tag_occurrences)?;
        let mut patches = Vec::<Patch>::new();
        let mut reviewed_bookmark_ranges = BTreeSet::new();
        let mut parents = BTreeSet::new();
        for (index, request) in requests {
            let (new_patches, parent, bounds) = match &request.target {
                Target::Bookmark { name, .. } => {
                    let bookmark = indexed_bookmarks
                        .iter()
                        .find(|bookmark| bookmark.record.name == *name)
                        .ok_or_else(|| conflict("structural bookmark does not exist"))?;
                    let start =
                        bookmark.record.start.as_ref().ok_or_else(|| {
                            unsupported("bookmark start is not in selected content")
                        })?;
                    let end =
                        bookmark.record.end.as_ref().ok_or_else(|| {
                            unsupported("bookmark end is not in selected content")
                        })?;
                    if bookmark.record.editor_marker {
                        return Err(unsupported("editor position bookmark is not editable"));
                    }
                    if start.paragraph == end.paragraph {
                        return Err(unsupported(
                            "same-paragraph bookmarks require the inline edit operation",
                        ));
                    }
                    let start_paragraph = bookmark
                        .start
                        .parent_element()
                        .filter(|node| xml::is(*node, xml::W, "p"))
                        .ok_or_else(|| unsupported("bookmark start is not a paragraph child"))?;
                    let end_paragraph = bookmark
                        .end
                        .parent_element()
                        .filter(|node| xml::is(*node, xml::W, "p"))
                        .ok_or_else(|| unsupported("bookmark end is not a paragraph child"))?;
                    let parent = start_paragraph
                        .parent_element()
                        .filter(|node| Some(*node) == end_paragraph.parent_element())
                        .ok_or_else(|| {
                            unsupported("structural bookmark crosses block containers")
                        })?;
                    if !container(parent)
                        || !crate::document_edit::plain_paragraph(start_paragraph)
                        || !crate::document_edit::plain_paragraph(end_paragraph)
                        || [start_paragraph, end_paragraph].iter().any(|paragraph| {
                            paragraph.ancestors().any(|node| {
                                !document::selected(node)
                                    || [
                                        "sdt",
                                        "customXml",
                                        "ins",
                                        "del",
                                        "moveFrom",
                                        "moveTo",
                                        "txbxContent",
                                    ]
                                    .iter()
                                    .any(|name| document::w(node, name))
                            })
                        })
                    {
                        return Err(unsupported(
                            "structural bookmark has complex boundary paragraphs",
                        ));
                    }
                    structural_bookmark_children(parent, start_paragraph, end_paragraph)?;
                    let inner = bookmark.start.range().end..bookmark.end.range().start;
                    if inner.start > inner.end
                        || bookmark_text(&doc, &inner) != request.expected_text
                    {
                        return Err(conflict("structural bookmark text differs"));
                    }
                    if doc
                        .descendants()
                        .filter(|node| node.is_element())
                        .any(|node| {
                            node.range().start >= inner.start
                                && node.range().end <= inner.end
                                && (marker(node).is_some() || xml::is(node, xml::W, "proofErr"))
                        })
                        || ranges
                            .iter()
                            .any(|range| *range != inner && clashes(range, &inner))
                    {
                        return Err(unsupported(
                            "structural bookmark contains a nested or intersecting range",
                        ));
                    }
                    let depth = parent
                        .ancestors()
                        .filter(|node| xml::is(*node, xml::W, "tbl"))
                        .count();
                    let replacement = fragment.render(&request.blocks, depth, limits)?;
                    let tail =
                        bookmark.start.range().end..paragraph_inner_end(source, start_paragraph)?;
                    let middle = start_paragraph.range().end..end_paragraph.range().start;
                    let head =
                        paragraph_content_start(source, end_paragraph)?..bookmark.end.range().start;
                    let mut bookmark_patches = Vec::new();
                    if !tail.is_empty() {
                        bookmark_patches.push(Patch::new(
                            tail,
                            String::new(),
                            ChangeKind::DocumentBlockEdit,
                        ));
                    }
                    bookmark_patches.push(Patch::new(
                        middle,
                        replacement,
                        ChangeKind::DocumentBlockEdit,
                    ));
                    if !head.is_empty() {
                        bookmark_patches.push(Patch::new(
                            head,
                            String::new(),
                            ChangeKind::DocumentBlockEdit,
                        ));
                    }
                    reviewed_bookmark_ranges.extend(
                        bookmark_patches
                            .iter()
                            .map(|patch| (patch.range.start, patch.range.end)),
                    );
                    report.schema_version = 2;
                    (bookmark_patches, parent, inner)
                }
                _ => {
                    let candidates = if request.target.block_name() == Some("p") {
                        &paragraphs
                    } else {
                        &tables
                    };
                    let node = *candidates
                        .get(request.target.index().expect("block target index"))
                        .ok_or_else(|| conflict("target block does not exist"))?;
                    let parent = node
                        .parent_element()
                        .ok_or_else(|| unsupported("block has no container"))?;
                    if !container(parent)
                        || node.ancestors().any(|node| {
                            !document::selected(node)
                                || [
                                    "sdt",
                                    "customXml",
                                    "ins",
                                    "del",
                                    "moveFrom",
                                    "moveTo",
                                    "txbxContent",
                                ]
                                .iter()
                                .any(|name| document::w(node, name))
                        })
                    {
                        return Err(unsupported("target has a complex block container"));
                    }
                    if text(node) != request.expected_text {
                        return Err(conflict("expected block text differs"));
                    }
                    let bounds = node.range();
                    let range = match request.position {
                        Position::Before => bounds.start..bounds.start,
                        Position::After => bounds.end..bounds.end,
                        Position::Replace => bounds.clone(),
                    };
                    if matches!(request.position, Position::Replace) && !removable(node) {
                        return Err(unsupported(
                            "replacement would remove complex content, range markers or a section",
                        ));
                    }
                    if ranges.iter().any(|marker| {
                        [range.start, range.end]
                            .iter()
                            .any(|point| marker.start <= *point && *point <= marker.end)
                    }) {
                        return Err(unsupported(
                            "block edit crosses or lies within a range marker",
                        ));
                    }
                    let depth = parent
                        .ancestors()
                        .filter(|node| xml::is(*node, xml::W, "tbl"))
                        .count();
                    let replacement = fragment.render(&request.blocks, depth, limits)?;
                    (
                        vec![Patch::new(
                            range,
                            replacement,
                            ChangeKind::DocumentBlockEdit,
                        )],
                        parent,
                        bounds,
                    )
                }
            };
            for (patch_index, new_patch) in new_patches.iter().enumerate() {
                if patches
                    .iter()
                    .any(|existing| clashes(&new_patch.range, &existing.range))
                    || new_patches[..patch_index]
                        .iter()
                        .any(|existing| clashes(&new_patch.range, &existing.range))
                {
                    return Err(reject(
                        "EDIT_CONFLICT",
                        "overlapping block edits or ambiguous insertion",
                    ));
                }
            }
            parents.insert((parent.range().start, parent.range().end));
            patches.extend(new_patches);
            report.edits.push(AppliedBlockEdit {
                index,
                target: request.target.clone(),
                position: request.position,
                expected_text_sha256: sha256(request.expected_text.as_bytes()),
                blocks_sha256: sha256(
                    &serde_json::to_vec(&request.blocks)
                        .map_err(|_| Error::Invariant("blocks serialization".into()))?,
                ),
                source_block_sha256: sha256(&source.as_bytes()[bounds]),
                inserted_blocks: request.blocks.len(),
            });
        }
        let structural_patches = || {
            patches
                .iter()
                .map(|p| Patch::new(p.range.clone(), p.replacement.clone(), p.kind))
                .collect()
        };
        let actual = if reviewed_bookmark_ranges.is_empty() {
            patch::apply_document_blocks(part, source, structural_patches(), limits)?
        } else {
            patch::apply_document_blocks_with_ranges(
                part,
                source,
                structural_patches(),
                &reviewed_bookmark_ranges,
                limits,
            )?
        };
        let updated = xml::parse(part, &actual, limits)?;
        for (start, end) in parents {
            let start = shifted(start, &patches)?;
            let end = shifted(end, &patches)?;
            let parent = updated
                .descendants()
                .find(|n| n.range() == (start..end) && container(*n))
                .ok_or_else(|| {
                    Error::Invariant("edited container moved outside declared changes".into())
                })?;
            validate_container(parent)?;
        }
        if actual != bytes {
            report.changed_parts.insert(
                part.into(),
                PartDigest {
                    before: sha256(bytes),
                    after: sha256(&actual),
                },
            );
            modified.parts.insert(part.into(), actual);
        }
    }
    let total = modified
        .parts
        .values()
        .try_fold(0usize, |a, b| a.checked_add(b.len()))
        .unwrap_or(usize::MAX);
    if total > limits.max_total_bytes {
        return Err(reject(
            "OUTPUT_SIZE",
            "edited package exceeds expanded budget",
        ));
    }
    let bytes = modified.write()?;
    if bytes.len() > limits.max_zip_bytes {
        return Err(reject("OUTPUT_SIZE", "edited package exceeds ZIP budget"));
    }
    let actual = Package::read(&bytes, limits)?;
    if actual.parts != modified.parts {
        return Err(Error::Invariant(
            "block edit output roundtrip differs".into(),
        ));
    }
    for (name, bytes) in &original.parts {
        if !report.changed_parts.contains_key(name) && actual.part(name) != Some(bytes.as_slice()) {
            return Err(Error::Invariant(
                "undeclared block edit part changed".into(),
            ));
        }
    }
    report.edits.sort_by_key(|e| e.index);
    report.size_bytes = bytes.len();
    report.output_sha256 = sha256(&bytes);
    if serde_json::to_vec(&report)
        .map_err(|_| Error::Invariant("block audit serialization".into()))?
        .len()
        > 96 * 1024
    {
        return Err(reject("OUTPUT_SIZE", "block audit exceeds 96KiB"));
    }
    Ok(BlockEditOutput { report, bytes })
}
