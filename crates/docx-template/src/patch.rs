//! All edits use immutable source coordinates, checked before output allocation.
use crate::{Change, ChangeKind, Error, Limits, sha256, xml};
use roxmltree::Node;
use std::{collections::BTreeMap, ops::Range};

pub(crate) struct Patch {
    pub range: Range<usize>,
    pub replacement: String,
    pub kind: ChangeKind,
}
impl Patch {
    pub fn new(range: Range<usize>, replacement: impl Into<String>, kind: ChangeKind) -> Self {
        Self {
            range,
            replacement: replacement.into(),
            kind,
        }
    }
}

pub(crate) fn apply(
    part: &str,
    source: &str,
    patches: Vec<Patch>,
    limits: &Limits,
) -> Result<(Vec<u8>, Vec<Change>), Error> {
    apply_inner(part, source, patches, limits, true)
}

/// The structural path accepts only whole, parsed XML comment slots. The
/// block renderer creates collision-free temporary slots, never request XML.
pub(crate) fn apply_block_slots(
    part: &str,
    source: &str,
    patches: Vec<Patch>,
    limits: &Limits,
) -> Result<(Vec<u8>, Vec<Change>), Error> {
    let doc = xml::parse(part, source.as_bytes(), limits)?;
    let comments = doc
        .descendants()
        .filter(|n| n.is_comment())
        .map(|n| (n.range().start, n.range().end))
        .collect::<std::collections::BTreeSet<_>>();
    if patches.iter().any(|p| {
        !matches!(p.kind, ChangeKind::BlockExpansion)
            || !comments.contains(&(p.range.start, p.range.end))
    }) {
        return Err(Error::Invariant(
            "structural patch must replace a complete parsed comment slot".into(),
        ));
    }
    apply_inner(part, source, patches, limits, false)
}

/// A separate authority for whole document blocks; scalar fill keeps its guard.
pub(crate) fn apply_document_blocks(
    part: &str,
    source: &str,
    patches: Vec<Patch>,
    limits: &Limits,
) -> Result<Vec<u8>, Error> {
    apply_document_blocks_with_ranges(
        part,
        source,
        patches,
        &std::collections::BTreeSet::new(),
        limits,
    )
}

/// The bookmark-aware structural path may additionally authorize exact ranges
/// reconstructed from paired markers. Callers cannot authorize request-provided
/// offsets: the reviewed set must come from the parsed immutable source.
pub(crate) fn apply_document_blocks_with_ranges(
    part: &str,
    source: &str,
    patches: Vec<Patch>,
    reviewed_ranges: &std::collections::BTreeSet<(usize, usize)>,
    limits: &Limits,
) -> Result<Vec<u8>, Error> {
    let doc = xml::parse(part, source.as_bytes(), limits)?;
    let ranges: std::collections::BTreeSet<_> = doc
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "p") || xml::is(*n, xml::W, "tbl"))
        .map(|n| (n.range().start, n.range().end))
        .collect();
    if patches.iter().any(|p| {
        !matches!(p.kind, ChangeKind::DocumentBlockEdit)
            || !(reviewed_ranges.contains(&(p.range.start, p.range.end))
                || if p.range.is_empty() {
                    ranges
                        .iter()
                        .any(|(a, b)| p.range.start == *a || p.range.start == *b)
                } else {
                    ranges.contains(&(p.range.start, p.range.end))
                })
    }) {
        return Err(Error::Invariant(
            "structural edit must target a complete parsed block or its boundary".into(),
        ));
    }
    apply_inner(part, source, patches, limits, false).map(|(bytes, _)| bytes)
}

fn apply_inner(
    part: &str,
    source: &str,
    mut patches: Vec<Patch>,
    limits: &Limits,
    scalar_guard: bool,
) -> Result<(Vec<u8>, Vec<Change>), Error> {
    patches.sort_by_key(|p| (p.range.start, p.range.end));
    let mut cursor = 0;
    let mut size = source.len();
    for p in &patches {
        if p.range.start < cursor
            || p.range.end > source.len()
            || p.range.start > p.range.end
            || !source.is_char_boundary(p.range.start)
            || !source.is_char_boundary(p.range.end)
        {
            return Err(Error::Invariant(
                "overlapping/out-of-bounds XML patch".into(),
            ));
        }
        cursor = p.range.end;
        size = size
            .checked_sub(p.range.len())
            .and_then(|n| n.checked_add(p.replacement.len()))
            .ok_or_else(|| Error::Invariant("output size overflow".into()))?;
        if size > limits.max_part_bytes {
            return Err(crate::model::reject(
                "OUTPUT_SIZE",
                "filled XML exceeds part limit",
            ));
        }
    }
    let mut output = Vec::with_capacity(size);
    let mut changes = Vec::new();
    cursor = 0;
    for p in patches {
        output.extend_from_slice(&source.as_bytes()[cursor..p.range.start]);
        output.extend_from_slice(p.replacement.as_bytes());
        if source[p.range.clone()] != p.replacement {
            changes.push(Change {
                part: part.into(),
                original_range: (p.range.start, p.range.end),
                before_sha256: sha256(&source.as_bytes()[p.range.clone()]),
                after_sha256: sha256(p.replacement.as_bytes()),
                replacement_bytes: p.replacement.len(),
                kind: p.kind,
            });
        }
        cursor = p.range.end;
    }
    output.extend_from_slice(&source.as_bytes()[cursor..]);
    xml::parse(part, &output, limits)?;
    if scalar_guard {
        structural_guard(part, source, &output, limits)?;
    }
    Ok((output, changes))
}

/// v1 may add paragraphs, but must preserve tables, sections and every original pPr.
fn structural_guard(part: &str, before: &str, after: &[u8], limits: &Limits) -> Result<(), Error> {
    let original = xml::parse(part, before.as_bytes(), limits)?;
    let updated = xml::parse(part, after, limits)?;
    let after = std::str::from_utf8(after).map_err(|e| Error::Invariant(e.to_string()))?;
    let shape = |doc: &roxmltree::Document<'_>, text: &str| {
        doc.descendants()
            .filter(|n| {
                n.tag_name().namespace() == Some(xml::W)
                    && matches!(n.tag_name().name(), "tbl" | "tr" | "tc")
            })
            .map(|n| {
                format!(
                    "{}:{}:{}",
                    n.tag_name().name(),
                    n.ancestors()
                        .filter(|p| p.tag_name().namespace() == Some(xml::W)
                            && matches!(p.tag_name().name(), "tbl" | "tr" | "tc"))
                        .count(),
                    &text[n.range().start..opening_end(n, text)]
                )
            })
            .collect::<Vec<_>>()
    };
    if shape(&original, before) != shape(&updated, after) {
        return Err(Error::Invariant(
            "table row/cell shape changed during v1 fill".into(),
        ));
    }
    let immutable = |doc: &roxmltree::Document<'_>, text: &str| {
        doc.descendants()
            .filter(|n| {
                n.tag_name().namespace() == Some(xml::W)
                    && matches!(
                        n.tag_name().name(),
                        "tblPr" | "trPr" | "tcPr" | "tblGrid" | "sectPr"
                    )
            })
            .map(|n| text[n.range()].to_owned())
            .collect::<Vec<_>>()
    };
    if immutable(&original, before) != immutable(&updated, after) {
        return Err(Error::Invariant(
            "table/section properties changed during v1 fill".into(),
        ));
    }
    let properties = |doc: &roxmltree::Document<'_>, text: &str| {
        let mut counts = BTreeMap::new();
        for p in doc.descendants().filter(|n| xml::is(*n, xml::W, "pPr")) {
            *counts.entry(text[p.range()].to_owned()).or_insert(0usize) += 1;
        }
        counts
    };
    let original_properties = properties(&original, before);
    let updated_properties = properties(&updated, after);
    if original_properties
        .iter()
        .any(|(p, count)| updated_properties.get(p).is_none_or(|n| n < count))
        || updated_properties
            .keys()
            .any(|p| !original_properties.contains_key(p))
    {
        return Err(Error::Invariant(
            "paragraph properties changed instead of being inherited".into(),
        ));
    }
    Ok(())
}

pub(crate) fn qname<'a>(node: Node<'_, '_>, source: &'a str) -> &'a str {
    source[node.range().start + 1..]
        .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("")
}

pub(crate) fn opening_end(node: Node<'_, '_>, source: &str) -> usize {
    node.range().start + xml::opening_end(&source[node.range()]).expect("validated XML start tag")
}

pub(crate) fn inner(node: Node<'_, '_>, source: &str, value: String, kind: ChangeKind) -> Patch {
    let open_end = opening_end(node, source);
    if source[node.range().start..open_end].ends_with("/>") {
        let opening = &source[node.range().start..open_end - 2];
        Patch::new(
            node.range(),
            format!("{opening}>{value}</{}>", qname(node, source)),
            kind,
        )
    } else {
        let end = source[node.range()]
            .rfind("</")
            .expect("validated closing tag")
            + node.range().start;
        Patch::new(open_end..end, value, kind)
    }
}

/// Change only attribute values or insert missing attributes/declarations in the opening tag.
pub(crate) fn attributes(
    node: Node<'_, '_>,
    source: &str,
    attrs: &[(&str, &str, &str)],
    kind: ChangeKind,
) -> Patch {
    let range = node.range().start..opening_end(node, source);
    let mut edits = Vec::new();
    let mut additions = String::new();
    let mut prefixes = BTreeMap::<String, String>::new();
    for (ns, name, value) in attrs {
        if let Some(a) = node.attribute_node((*ns, *name)) {
            edits.push((a.range_value(), xml::escape(value)));
            continue;
        }
        let prefix = if let Some(prefix) = prefixes.get(*ns) {
            prefix.clone()
        } else {
            let existing = node
                .namespaces()
                .find(|n| n.uri() == *ns && n.name().is_some());
            let prefix = if let Some(n) = existing {
                n.name().unwrap_or("").to_owned()
            } else {
                let mut i = 0;
                let mut prefix = "lomcp0".to_owned();
                while node.lookup_namespace_uri(Some(&prefix)).is_some()
                    || prefixes.values().any(|p| p == &prefix)
                {
                    i += 1;
                    prefix = format!("lomcp{i}");
                }
                additions.push_str(&format!(" xmlns:{prefix}=\"{}\"", xml::escape(ns)));
                prefix
            };
            prefixes.insert((*ns).into(), prefix.clone());
            prefix
        };
        additions.push_str(&format!(" {prefix}:{name}=\"{}\"", xml::escape(value)));
    }
    let insert = range.end
        - if source[range.clone()].ends_with("/>") {
            2
        } else {
            1
        };
    edits.push((insert..insert, additions));
    edits.sort_by_key(|(r, _)| r.start);
    let mut output = String::new();
    let mut cursor = range.start;
    for (r, value) in edits {
        output.push_str(&source[cursor..r.start]);
        output.push_str(&value);
        cursor = r.end;
    }
    output.push_str(&source[cursor..range.end]);
    Patch::new(range, output, kind)
}

pub(crate) fn bindings(node: Node<'_, '_>) -> String {
    let mut output = String::new();
    for ns in node.namespaces() {
        if ns.name() == Some("xml") {
            continue;
        }
        let attr = ns
            .name()
            .map(|p| format!("xmlns:{p}"))
            .unwrap_or_else(|| "xmlns".into());
        output.push_str(&format!(" {attr}=\"{}\"", xml::escape(ns.uri())));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structural_authority_is_limited_to_whole_parsed_blocks_and_does_not_relax_scalar_fill() {
        let source = format!(
            "<w:document xmlns:w='{}'><w:body><w:p><w:r><w:t>A</w:t></w:r></w:p><w:sectPr/></w:body></w:document>",
            xml::W
        );
        let doc = xml::parse("word/document.xml", source.as_bytes(), &Limits::default()).unwrap();
        let p = doc
            .descendants()
            .find(|n| xml::is(*n, xml::W, "p"))
            .unwrap();
        let insert = "<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>";
        assert!(
            apply(
                "word/document.xml",
                &source,
                vec![Patch::new(
                    p.range().start..p.range().start,
                    insert,
                    ChangeKind::Text
                )],
                &Limits::default()
            )
            .is_err()
        );
        assert!(
            apply_document_blocks(
                "word/document.xml",
                &source,
                vec![Patch::new(
                    p.range().start..p.range().start,
                    insert,
                    ChangeKind::DocumentBlockEdit
                )],
                &Limits::default()
            )
            .is_ok()
        );
        for (range, kind) in [
            (1..4, ChangeKind::DocumentBlockEdit),
            (p.range(), ChangeKind::Text),
        ] {
            assert!(
                apply_document_blocks(
                    "word/document.xml",
                    &source,
                    vec![Patch::new(range, "", kind)],
                    &Limits::default()
                )
                .is_err()
            );
        }
    }
    #[test]
    fn rejects_mutations_outside_text_even_if_a_patch_declares_the_region() {
        let original = format!(
            "<w:document xmlns:w='{}'><w:body><w:tbl><w:tblPr><w:tblW w:w='100'/></w:tblPr><w:tr><w:tc><w:tcPr><w:tcW w:w='100'/></w:tcPr><w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr><w:r><w:t>before</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr/></w:body></w:document>",
            xml::W
        );
        for mutation in [
            original.replace("w:w='100'", "w:w='200'"),
            original.replace("w:val='Body'", "w:val='Other'"),
            original.replace("<w:tr>", "<w:tr w:rsidR='12345678'>"),
        ] {
            let edits = vec![Patch::new(0..original.len(), mutation, ChangeKind::Text)];
            assert!(matches!(
                apply("word/document.xml", &original, edits, &Limits::default()),
                Err(Error::Invariant(_))
            ));
        }
    }
}
