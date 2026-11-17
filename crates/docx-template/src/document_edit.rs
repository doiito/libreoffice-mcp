//! Atomic immutable-source inline edits. Does not implement file save/overwrite.
pub use crate::run_format::InlineFormat;
use crate::{
    ChangeKind, Error, Limits, Package, PartDigest, bookmarks, document, inject,
    model::reject,
    patch::{self, Patch},
    render::Rendered,
    scan::TextSpan,
    sha256, xml,
};
use roxmltree::{Node, NodeId};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TextTarget {
    Range {
        part: String,
        paragraph: usize,
        start_byte: usize,
        end_byte: usize,
    },
    Bookmark {
        part: String,
        name: String,
    },
}
impl TextTarget {
    pub fn part(&self) -> &str {
        match self {
            Self::Range { part, .. } | Self::Bookmark { part, .. } => part,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextEdit {
    pub target: TextTarget,
    pub expected_text: String,
    pub replacement: String,
    #[serde(
        default,
        deserialize_with = "crate::run_format::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub format: Option<InlineFormat>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedEdit {
    pub index: usize,
    pub part: String,
    pub paragraph: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub bookmark: Option<String>,
    pub expected_text_sha256: String,
    pub replacement_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_sha256: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditReport {
    pub schema_version: u16,
    pub input_sha256: String,
    pub output_sha256: String,
    pub size_bytes: usize,
    pub edits: Vec<AppliedEdit>,
    pub changed_parts: BTreeMap<String, PartDigest>,
}
pub struct EditOutput {
    pub report: EditReport,
    pub bytes: Vec<u8>,
}

pub fn validate_request(expected_sha256: &str, edits: &[TextEdit]) -> Result<(), Error> {
    if expected_sha256.len() != 64
        || !expected_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::Value(
            "expected_input_sha256 must be a lowercase SHA256".into(),
        ));
    }
    if edits.is_empty() || edits.len() > 64 {
        return Err(Error::Value(
            "a text edit batch must have 1..64 edits".into(),
        ));
    }
    let mut size = 0usize;
    for edit in edits {
        if crate::classify_part(edit.target.part()) != crate::PartClass::Core
            || edit.target.part().len() > 1024
        {
            return Err(Error::Value(
                "target must name a supported story part".into(),
            ));
        }
        if let TextTarget::Bookmark { name, .. } = &edit.target
            && (name.is_empty() || name.len() > 256 || name.chars().any(char::is_control))
        {
            return Err(Error::Value("invalid bookmark name".into()));
        }
        xml::validate_value(&edit.replacement)?;
        if let Some(format) = &edit.format {
            format.validate()?;
            if edit.replacement.is_empty() {
                return Err(Error::Value(
                    "format requires nonempty replacement text".into(),
                ));
            }
        }
        size = size
            .saturating_add(edit.expected_text.len())
            .saturating_add(edit.replacement.len());
    }
    if size > 128 * 1024 {
        return Err(Error::Value(
            "text edit batch exceeds 128KiB text budget".into(),
        ));
    }
    Ok(())
}

/// A deliberately explicit supported subset: do not silently erase fields or controls.
pub(crate) fn plain_paragraph(p: Node<'_, '_>) -> bool {
    if !xml::is(p, xml::W, "p") || !document::selected(p) {
        return false;
    }
    if p.ancestors().skip(1).any(|n| {
        n.is_element()
            && (n.tag_name().namespace() != Some(xml::W)
                || !matches!(
                    n.tag_name().name(),
                    "document"
                        | "body"
                        | "tbl"
                        | "tr"
                        | "tc"
                        | "hdr"
                        | "ftr"
                        | "footnotes"
                        | "footnote"
                        | "endnotes"
                        | "endnote"
                        | "comments"
                        | "comment"
                ))
    }) {
        return false;
    }
    p.descendants().filter(|n| n.is_element()).all(|n| {
        if n.ancestors()
            .take_while(|a| *a != p)
            .any(|a| xml::is(a, xml::W, "pPr") || xml::is(a, xml::W, "rPr"))
        {
            return document::token_text(n).is_none();
        }
        n.tag_name().namespace() == Some(xml::W)
            && match n.tag_name().name() {
                "p" => n == p,
                "pPr" | "r" | "bookmarkStart" | "bookmarkEnd" | "proofErr" => n.parent() == Some(p),
                "rPr" | "t" | "tab" | "cr" | "noBreakHyphen" | "softHyphen" | "br" => {
                    n.parent()
                        .is_some_and(|r| xml::is(r, xml::W, "r") && r.parent() == Some(p))
                        && (!xml::is(n, xml::W, "br")
                            || n.attribute((xml::W, "type"))
                                .is_none_or(|v| v == "textWrapping"))
                        && (xml::is(n, xml::W, "rPr")
                            || xml::is(n, xml::W, "t")
                            || !n.children().any(|c| {
                                c.is_element() || c.text().is_some_and(|v| !v.trim().is_empty())
                            }))
                }
                _ => false,
            }
    })
}

struct SpanEdits {
    span: TextSpan,
    edits: Vec<inject::Edit>,
    control: bool,
}
struct Resolved<'a, 'i> {
    paragraph: usize,
    p: Node<'a, 'i>,
    range: Range<usize>,
    xml_range: Option<Range<usize>>,
    insertion: Option<usize>,
    bookmark: Option<String>,
}

pub(crate) fn protected(package: &Package, limits: &Limits) -> Result<bool, Error> {
    let Some(settings) = package.part("word/settings.xml") else {
        return Ok(false);
    };
    let doc = xml::parse("word/settings.xml", settings, limits)?;
    Ok(doc.descendants().any(|n| {
        document::w(n, "writeProtection")
            || document::w(n, "documentProtection")
                && !document::attr(n, "enforcement")
                    .is_some_and(|v| matches!(v, "0" | "false" | "off"))
    }))
}

pub fn edit(
    input: &[u8],
    expected_sha256: &str,
    edits: &[TextEdit],
    limits: &Limits,
) -> Result<EditOutput, Error> {
    validate_request(expected_sha256, edits)?;
    if sha256(input) != expected_sha256 {
        return Err(reject(
            "DOCUMENT_CONFLICT",
            "input SHA256 precondition failed",
        ));
    }
    let original = Package::read(input, limits)?;
    if protected(&original, limits)? {
        return Err(reject(
            "EDIT_UNSUPPORTED",
            "protected document editing is unavailable",
        ));
    }
    let mut modified = original.clone();
    let mut report = EditReport {
        schema_version: 1,
        input_sha256: expected_sha256.into(),
        output_sha256: String::new(),
        size_bytes: 0,
        edits: Vec::new(),
        changed_parts: BTreeMap::new(),
    };
    let mut by_part = BTreeMap::<&str, Vec<(usize, &TextEdit)>>::new();
    let mut output_expectations = BTreeMap::new();
    for (i, edit) in edits.iter().enumerate() {
        by_part
            .entry(edit.target.part())
            .or_default()
            .push((i, edit));
    }
    for (part, requests) in by_part {
        let bytes = original
            .part(part)
            .ok_or_else(|| reject("DOCUMENT_CONFLICT", "target story does not exist"))?;
        let source =
            std::str::from_utf8(bytes).map_err(|_| Error::Invariant("validated UTF8".into()))?;
        let doc = xml::parse(part, bytes, limits)?;
        document::story_root(part, &doc)?;
        let paragraphs: Vec<_> = doc
            .descendants()
            .filter(|n| document::w(*n, "p") && document::selected(*n))
            .collect();
        let inventory = bookmarks::index(part, &doc, limits.max_tag_occurrences)?;
        let named: HashMap<_, _> = inventory
            .iter()
            .map(|b| (b.record.name.as_str(), b))
            .collect();
        let mut spans = HashMap::<NodeId, SpanEdits>::new();
        let mut insertions = Vec::new();
        let mut used = HashMap::<usize, Vec<Range<usize>>>::new();
        let mut expected = BTreeMap::<usize, Vec<crate::document_edit_output::ExpectedEdit>>::new();
        let mut expansion_budget = source.len();
        let mut paragraph_views = HashMap::new();
        for (index, request) in requests {
            let resolved = match &request.target {
                TextTarget::Range {
                    paragraph,
                    start_byte,
                    end_byte,
                    ..
                } => {
                    let p = *paragraphs
                        .get(*paragraph)
                        .ok_or_else(|| reject("DOCUMENT_CONFLICT", "paragraph does not exist"))?;
                    Resolved {
                        paragraph: *paragraph,
                        p,
                        range: *start_byte..*end_byte,
                        xml_range: None,
                        insertion: None,
                        bookmark: None,
                    }
                }
                TextTarget::Bookmark { name, .. } => {
                    let b = named
                        .get(name.as_str())
                        .ok_or_else(|| reject("DOCUMENT_CONFLICT", "bookmark does not exist"))?;
                    if !b.record.text_editable {
                        return Err(reject(
                            "EDIT_UNSUPPORTED",
                            b.record.reason.as_deref().unwrap_or("unsupported bookmark"),
                        ));
                    }
                    let start = b.record.start.as_ref().expect("editable bookmark position");
                    let end = b.record.end.as_ref().expect("editable bookmark position");
                    Resolved {
                        paragraph: start.paragraph,
                        p: paragraphs[start.paragraph],
                        range: start.byte_offset..end.byte_offset,
                        xml_range: Some(b.start.range().end..b.end.range().start),
                        insertion: Some(b.start.range().end),
                        bookmark: Some(name.clone()),
                    }
                }
            };
            if !plain_paragraph(resolved.p) {
                return Err(reject(
                    "EDIT_UNSUPPORTED",
                    "paragraph has complex inline content or unsupported ancestors",
                ));
            }
            let (text, nodes) = paragraph_views
                .entry(resolved.paragraph)
                .or_insert_with(|| {
                    let mut text = String::new();
                    let mut nodes = Vec::new();
                    for node in resolved
                        .p
                        .descendants()
                        .filter(|n| n.is_element() && document::token_text(*n).is_some())
                    {
                        let start = text.len();
                        text.push_str(document::token_text(node).unwrap_or(""));
                        nodes.push((node, start..text.len()));
                    }
                    (text, nodes)
                });
            if resolved.range.start > resolved.range.end
                || resolved.range.end > text.len()
                || !text.is_char_boundary(resolved.range.start)
                || !text.is_char_boundary(resolved.range.end)
                || text[resolved.range.clone()] != request.expected_text
            {
                return Err(reject(
                    "DOCUMENT_CONFLICT",
                    "text range or expected_text precondition failed",
                ));
            }
            let ranges = used.entry(resolved.paragraph).or_default();
            if ranges.iter().any(|r| {
                if r.is_empty() || resolved.range.is_empty() {
                    r.start <= resolved.range.end && resolved.range.start <= r.end
                } else {
                    r.start < resolved.range.end && resolved.range.start < r.end
                }
            }) {
                return Err(reject(
                    "EDIT_CONFLICT",
                    "overlapping edits or ambiguous insertion",
                ));
            }
            ranges.push(resolved.range.clone());
            if resolved.bookmark.is_none()
                && inventory.iter().any(|b| {
                    [b.record.start.as_ref(), b.record.end.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|pos| {
                            pos.paragraph == resolved.paragraph
                                && if resolved.range.is_empty() {
                                    pos.byte_offset == resolved.range.start
                                } else {
                                    pos.byte_offset > resolved.range.start
                                        && pos.byte_offset < resolved.range.end
                                }
                        })
                })
            {
                return Err(reject(
                    "EDIT_UNSUPPORTED",
                    "ordinary range crosses a bookmark boundary",
                ));
            }
            let mut first = true;
            let normalized = request
                .replacement
                .replace("\r\n", "\n")
                .replace('\r', "\n");
            let mut properties_sha256 = None;
            let mut touched_control = false;
            if resolved.range.is_empty() {
                let candidate = nodes.iter().find(|(n, r)| {
                    if let Some(xml_range) = &resolved.xml_range {
                        xml_range.start <= n.range().start && n.range().end <= xml_range.end
                    } else {
                        r.start <= resolved.range.start
                            && (resolved.range.start < r.end
                                || resolved.range.start == text.len() && r.end == text.len())
                    }
                });
                if let Some((node, range)) = candidate {
                    let offset = resolved.range.start - range.start;
                    let inline = request
                        .format
                        .as_ref()
                        .map(|format| {
                            crate::run_format::splice(
                                Some(*node),
                                source,
                                format,
                                &normalized,
                                &mut expansion_budget,
                                limits,
                            )
                        })
                        .transpose()?;
                    properties_sha256 = inline.as_ref().map(|s| s.properties_sha256.clone());
                    touched_control = !xml::is(*node, xml::W, "t");
                    queue(
                        &mut spans,
                        *node,
                        range.start,
                        offset..offset,
                        &request.replacement,
                        inline,
                    )?;
                } else {
                    let at = resolved.insertion.unwrap_or_else(|| {
                        source[resolved.p.range()]
                            .rfind("</")
                            .map(|v| v + resolved.p.range().start)
                            .unwrap_or(resolved.p.range().start)
                    });
                    let inline = request
                        .format
                        .as_ref()
                        .map(|format| {
                            crate::run_format::splice(
                                None,
                                source,
                                format,
                                &normalized,
                                &mut expansion_budget,
                                limits,
                            )
                        })
                        .transpose()?;
                    properties_sha256 = inline.as_ref().map(|s| s.properties_sha256.clone());
                    let run = inline.map(|s| s.content(&normalized)).unwrap_or_else(|| {
                        format!(
                            "<lomcpw:r xmlns:lomcpw=\"{}\">{}</lomcpw:r>",
                            xml::W,
                            inject::new_text(&request.replacement)
                        )
                    });
                    // Empty self-closing paragraphs need an inner patch, not insertion before <p/>.
                    if resolved.bookmark.is_none() && source[resolved.p.range()].ends_with("/>") {
                        insertions.push(patch::inner(resolved.p, source, run, ChangeKind::Text));
                    } else {
                        insertions.push(Patch::new(at..at, run, ChangeKind::Text));
                    }
                }
            } else {
                for (node, range) in nodes.iter().cloned() {
                    let begin = range.start.max(resolved.range.start);
                    let end = range.end.min(resolved.range.end);
                    if begin < end {
                        if let Some(x) = &resolved.xml_range
                            && (node.range().start < x.start || node.range().end > x.end)
                        {
                            return Err(reject("EDIT_UNSUPPORTED", "bookmark cuts a text element"));
                        }
                        let inline = if first {
                            request
                                .format
                                .as_ref()
                                .map(|format| {
                                    crate::run_format::splice(
                                        Some(node),
                                        source,
                                        format,
                                        &normalized,
                                        &mut expansion_budget,
                                        limits,
                                    )
                                })
                                .transpose()?
                        } else {
                            None
                        };
                        if let Some(s) = &inline {
                            properties_sha256 = Some(s.properties_sha256.clone());
                        }
                        touched_control |= !xml::is(node, xml::W, "t");
                        queue(
                            &mut spans,
                            node,
                            range.start,
                            begin - range.start..end - range.start,
                            if first { &request.replacement } else { "" },
                            inline,
                        )?;
                        first = false;
                    }
                }
                if first {
                    return Err(Error::Invariant("missing edit anchor".into()));
                }
            }
            expected.entry(resolved.paragraph).or_default().push(
                crate::document_edit_output::ExpectedEdit {
                    range: resolved.range.clone(),
                    replacement: normalized.clone(),
                    properties_sha256,
                },
            );
            let extended = request.format.is_some()
                || touched_control
                || request.replacement.contains(['\n', '\r', '\t']);
            if extended {
                report.schema_version = 2;
            }
            report.edits.push(AppliedEdit {
                index,
                part: part.into(),
                paragraph: resolved.paragraph,
                start_byte: resolved.range.start,
                end_byte: resolved.range.end,
                bookmark: resolved.bookmark,
                expected_text_sha256: sha256(request.expected_text.as_bytes()),
                replacement_sha256: sha256(request.replacement.as_bytes()),
                rendered_sha256: extended.then(|| sha256(normalized.as_bytes())),
                format_sha256: request
                    .format
                    .as_ref()
                    .map(|f| sha256(&serde_json::to_vec(f).expect("format serialization"))),
            });
        }
        for mut entry in spans.into_values() {
            entry.edits.sort_by_key(|e| (e.range.start, e.range.end));
            let replacement = if entry.control {
                render_control(source, &entry.span, &entry.edits)?
            } else {
                inject::render_node(source, &entry.span, &entry.edits)?
            };
            insertions.push(Patch::new(entry.span.range, replacement, ChangeKind::Text));
        }
        let (updated, _) = patch::apply(part, source, insertions, limits)?;
        output_expectations.insert(part.to_owned(), expected);
        if updated != bytes {
            report.changed_parts.insert(
                part.into(),
                PartDigest {
                    before: sha256(bytes),
                    after: sha256(&updated),
                },
            );
            modified.parts.insert(part.into(), updated);
        }
    }
    let expanded = modified
        .parts
        .values()
        .try_fold(0usize, |n, b| n.checked_add(b.len()))
        .unwrap_or(usize::MAX);
    if expanded > limits.max_total_bytes {
        return Err(reject(
            "OUTPUT_SIZE",
            "edited package exceeds expanded byte limit",
        ));
    }
    let bytes = modified.write()?;
    if bytes.len() > limits.max_zip_bytes {
        return Err(reject(
            "OUTPUT_SIZE",
            "edited DOCX exceeds reopenable upload size limit",
        ));
    }
    let verified = Package::read(&bytes, limits)?;
    if verified.parts != modified.parts {
        return Err(Error::Invariant("edited package round trip differs".into()));
    }
    for (part, expected) in &output_expectations {
        crate::document_edit_output::validate(
            part,
            std::str::from_utf8(&original.parts[part])
                .map_err(|_| Error::Invariant("validated UTF8".into()))?,
            &verified.parts[part],
            expected,
            limits,
        )?;
    }
    for (name, original_bytes) in &original.parts {
        if !report.changed_parts.contains_key(name)
            && verified.part(name) != Some(original_bytes.as_slice())
        {
            return Err(Error::Invariant(
                "undeclared part changed during editing".into(),
            ));
        }
    }
    report.edits.sort_by_key(|e| e.index);
    report.size_bytes = bytes.len();
    report.output_sha256 = sha256(&bytes);
    if serde_json::to_vec(&report)
        .map_err(|_| Error::Invariant("edit report serialization".into()))?
        .len()
        > 96 * 1024
    {
        return Err(reject("OUTPUT_SIZE", "edit report exceeds byte budget"));
    }
    Ok(EditOutput { report, bytes })
}

fn queue(
    spans: &mut HashMap<NodeId, SpanEdits>,
    node: Node<'_, '_>,
    joined_start: usize,
    range: Range<usize>,
    replacement: &str,
    inline: Option<std::sync::Arc<crate::run_format::Splice>>,
) -> Result<(), Error> {
    if xml::is(node, xml::W, "t")
        && (inline.is_some() || replacement.contains(['\n', '\r', '\t']))
        && !crate::blocks::ids::supported(node)
    {
        return Err(reject(
            "EDIT_UNSUPPORTED",
            "text split has unsupported unique identifiers",
        ));
    }
    let entry = spans.entry(node.id()).or_insert_with(|| SpanEdits {
        span: TextSpan {
            range: node.range(),
            text: document::token_text(node).unwrap_or("").into(),
            joined_start,
            scope: Vec::new(),
            forbidden: None,
            space_value: node
                .attribute_node(("http://www.w3.org/XML/1998/namespace", "space"))
                .map(|a| a.range_value()),
            locale: None,
            split: None,
            allow_soft_breaks: true,
            allow_image: false,
        },
        edits: Vec::new(),
        control: !xml::is(node, xml::W, "t"),
    });
    let mut value = Rendered::text(replacement);
    value.inline = inline;
    entry.edits.push(inject::Edit { range, value });
    Ok(())
}

fn render_control(source: &str, node: &TextSpan, edits: &[inject::Edit]) -> Result<String, Error> {
    let raw = &source[node.range.clone()];
    let mut cursor = 0;
    let mut out = String::new();
    for edit in edits {
        if edit.range.start < cursor
            || edit.range.end > node.text.len()
            || (edit.range.start != 0 && edit.range.start != node.text.len())
            || (edit.range.end != 0 && edit.range.end != node.text.len())
        {
            return Err(Error::Invariant("invalid control token edit".into()));
        }
        if edit.range.start > cursor {
            out.push_str(raw);
        }
        let text = edit.value.visible();
        if let Some(inline) = &edit.value.inline {
            out.push_str(&inline.content(&text));
        } else if !text.is_empty() {
            out.push_str(&inject::new_text(&text));
        }
        cursor = edit.range.end;
    }
    if cursor < node.text.len() {
        out.push_str(raw);
    }
    Ok(out)
}
