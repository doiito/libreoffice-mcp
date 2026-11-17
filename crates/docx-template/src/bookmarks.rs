//! Paired, bounded bookmark inventory. Names are identifiers, never instructions.
use crate::{Error, Limits, Package, document, model::reject, sha256, xml};
use roxmltree::{Document, Node, NodeId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const VIEW_REVISION: &str = "docx-bookmarks/v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub paragraph: usize,
    pub byte_offset: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarkRecord {
    pub part: String,
    pub id: String,
    pub name: String,
    pub editor_marker: bool,
    pub hidden: bool,
    pub start: Option<Position>,
    pub end: Option<Position>,
    pub text_editable: bool,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarkReport {
    pub schema_version: u16,
    pub input_sha256: String,
    pub view_revision: String,
    pub records: usize,
    pub editor_markers: usize,
    pub business_bookmarks: usize,
    pub size_bytes: usize,
    pub sha256: String,
}
pub struct Inventory {
    pub report: BookmarkReport,
    pub bytes: Vec<u8>,
}
pub(crate) struct IndexedBookmark<'a, 'i> {
    pub start: Node<'a, 'i>,
    pub end: Node<'a, 'i>,
    pub record: BookmarkRecord,
}

/// Coordinates use the same selected paragraphs and tokens as extract_text.
pub(crate) fn index<'a, 'i>(
    part: &str,
    doc: &'a Document<'i>,
    limit: usize,
) -> Result<Vec<IndexedBookmark<'a, 'i>>, Error> {
    use document::{attr, selected, w};
    let paragraphs: HashMap<_, _> = doc
        .descendants()
        .filter(|n| w(*n, "p") && selected(*n))
        .enumerate()
        .map(|(i, n)| (n.id(), i))
        .collect();
    let mut offsets = HashMap::<NodeId, usize>::new();
    let mut starts = BTreeMap::new();
    let mut ends = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut marker_offsets = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        let p = node.ancestors().find(|n| w(*n, "p"));
        if w(node, "bookmarkStart") || w(node, "bookmarkEnd") {
            marker_offsets.push(node.range().start);
            let id = attr(node, "id")
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|v| *v <= i32::MAX as u32)
                .ok_or_else(|| reject("BOOKMARK_STRUCTURE", "invalid bookmark ID"))?;
            let position = p.filter(|_| selected(node)).and_then(|p| {
                paragraphs.get(&p.id()).map(|i| Position {
                    paragraph: *i,
                    byte_offset: *offsets.get(&p.id()).unwrap_or(&0),
                })
            });
            if w(node, "bookmarkStart") {
                let name = attr(node, "name")
                    .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
                    .ok_or_else(|| reject("BOOKMARK_STRUCTURE", "invalid bookmark name"))?;
                if !names.insert(name) || starts.insert(id, (node, position)).is_some() {
                    return Err(reject(
                        "BOOKMARK_STRUCTURE",
                        "duplicate bookmark name or start ID",
                    ));
                }
                if starts.len() > limit {
                    return Err(reject("BOOKMARK_LIMIT", "too many bookmarks"));
                }
            } else if ends.insert(id, (node, position)).is_some() {
                return Err(reject("BOOKMARK_STRUCTURE", "duplicate bookmark end ID"));
            }
            if ends.len() > limit {
                return Err(reject("BOOKMARK_LIMIT", "too many bookmark end markers"));
            }
        }
        if selected(node)
            && let Some(p) = p
            && paragraphs.contains_key(&p.id())
            && let Some(text) = document::token_text(node)
        {
            *offsets.entry(p.id()).or_default() += text.len();
        }
    }
    if starts.len() != ends.len() {
        return Err(reject("BOOKMARK_STRUCTURE", "unpaired bookmark markers"));
    }
    let mut result = Vec::with_capacity(starts.len());
    let mut plain_cache = HashMap::new();
    for (id, (start, position)) in starts {
        let (end, end_position) = ends
            .remove(&id)
            .ok_or_else(|| reject("BOOKMARK_STRUCTURE", "unpaired bookmark ID"))?;
        if end.range().start < start.range().end {
            return Err(reject(
                "BOOKMARK_STRUCTURE",
                "bookmark ends before its start",
            ));
        }
        let name = attr(start, "name").expect("validated");
        let editor_marker = matches!(name, "_GoBack" | "CURMOUSEPOS");
        let reason = if editor_marker {
            Some("EDITOR_POSITION")
        } else if position.as_ref().zip(end_position.as_ref()).is_none() {
            Some("UNSELECTED_OR_NON_PARAGRAPH_BOUNDARY")
        } else if position.as_ref().map(|v| v.paragraph)
            != end_position.as_ref().map(|v| v.paragraph)
        {
            Some("CROSS_PARAGRAPH")
        } else if let Some(p) = start.ancestors().find(|n| w(*n, "p")) {
            if start.parent() != Some(p)
                || end.parent() != Some(p)
                || !*plain_cache
                    .entry(p.id())
                    .or_insert_with(|| crate::document_edit::plain_paragraph(p))
            {
                Some("COMPLEX_INLINE_CONTENT")
            } else if marker_offsets
                .get(
                    marker_offsets
                        .binary_search(&start.range().start)
                        .expect("indexed marker")
                        + 1,
                )
                .is_some_and(|offset| *offset < end.range().start)
            {
                Some("INTERLEAVED_BOOKMARK")
            } else {
                None
            }
        } else {
            Some("UNSELECTED_OR_NON_PARAGRAPH_BOUNDARY")
        };
        result.push(IndexedBookmark {
            start,
            end,
            record: BookmarkRecord {
                part: part.into(),
                id: attr(start, "id").expect("validated").into(),
                name: name.into(),
                editor_marker,
                hidden: name.starts_with('_'),
                start: position,
                end: end_position,
                text_editable: reason.is_none(),
                reason: reason.map(str::to_owned),
            },
        });
    }
    result.sort_by_key(|b| b.start.range().start);
    Ok(result)
}

pub fn inventory(input: &[u8], limits: &Limits) -> Result<Inventory, Error> {
    let package = Package::read(input, limits)?;
    let protected = crate::document_edit::protected(&package, limits)?;
    let mut bytes = Vec::new();
    let mut records = 0;
    let mut editor_markers = 0;
    for part in document::stories(&package) {
        let doc = xml::parse(part, package.part(part).expect("selected part"), limits)?;
        document::story_root(part, &doc)?;
        for mut bookmark in index(
            part,
            &doc,
            limits.max_tag_occurrences.saturating_sub(records),
        )? {
            if protected && bookmark.record.text_editable {
                bookmark.record.text_editable = false;
                bookmark.record.reason = Some("DOCUMENT_PROTECTION".into());
            }
            let line = serde_json::to_vec(&bookmark.record)
                .map_err(|_| Error::Invariant("bookmark serialization".into()))?;
            if line.len() + 1 > document::RECORD_LIMIT
                || bytes.len().saturating_add(line.len() + 1) > document::EXTRACTION_LIMIT
            {
                return Err(reject(
                    "BOOKMARK_LIMIT",
                    "bookmark snapshot byte budget exceeded",
                ));
            }
            editor_markers += usize::from(bookmark.record.editor_marker);
            records += 1;
            bytes.extend_from_slice(&line);
            bytes.push(b'\n');
        }
    }
    Ok(Inventory {
        report: BookmarkReport {
            schema_version: 1,
            input_sha256: sha256(input),
            view_revision: VIEW_REVISION.into(),
            records,
            editor_markers,
            business_bookmarks: records - editor_markers,
            size_bytes: bytes.len(),
            sha256: sha256(&bytes),
        },
        bytes,
    })
}
