//! Bind actual edited XML to original coordinates, text and inherited format.
use crate::{Error, Limits, bookmarks, document, sha256, xml};
use roxmltree::Node;
use std::{collections::BTreeMap, ops::Range};

pub(crate) struct ExpectedEdit {
    pub range: Range<usize>,
    pub replacement: String,
    pub properties_sha256: Option<String>,
}
fn text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(|n| n.is_element() && document::selected(*n))
        .filter_map(document::token_text)
        .collect()
}
fn failure() -> Error {
    Error::Invariant(
        "edited output differs from requested text, run format or bookmark binding".into(),
    )
}
fn paragraphs<'a, 'i>(doc: &'a roxmltree::Document<'i>) -> Vec<Node<'a, 'i>> {
    doc.descendants()
        .filter(|n| document::w(*n, "p") && document::selected(*n))
        .collect()
}

pub(crate) fn validate(
    part: &str,
    before: &str,
    after: &[u8],
    expected: &BTreeMap<usize, Vec<ExpectedEdit>>,
    limits: &Limits,
) -> Result<(), Error> {
    let old = xml::parse(part, before.as_bytes(), limits)?;
    let new = xml::parse(part, after, limits)?;
    let after = std::str::from_utf8(after).map_err(|_| failure())?;
    let original = paragraphs(&old);
    let updated = paragraphs(&new);
    if original.len() != updated.len() {
        return Err(failure());
    }
    for (index, edits) in expected {
        let mut edits: Vec<_> = edits.iter().collect();
        edits.sort_by_key(|e| (e.range.start, e.range.end));
        let mut wanted = String::new();
        let source = text(original[*index]);
        let mut cursor = 0;
        let mut bound = Vec::new();
        for edit in edits {
            wanted.push_str(&source[cursor..edit.range.start]);
            let begin = wanted.len();
            wanted.push_str(&edit.replacement);
            cursor = edit.range.end;
            if let Some(properties) = &edit.properties_sha256 {
                bound.push((begin..wanted.len(), properties, &edit.replacement));
            }
        }
        wanted.push_str(&source[cursor..]);
        if text(updated[*index]) != wanted {
            return Err(failure());
        }
        let mut offset = 0;
        let mut runs = Vec::new();
        for run in updated[*index]
            .children()
            .filter(|n| xml::is(*n, xml::W, "r"))
        {
            let value = text(run);
            let start = offset;
            offset += value.len();
            let properties = run
                .children()
                .find(|n| xml::is(*n, xml::W, "rPr"))
                .map(|n| sha256(after[n.range()].as_bytes()));
            runs.push((start..offset, properties, value));
        }
        for (range, properties, replacement) in bound {
            if !runs
                .iter()
                .any(|(r, p, t)| r == &range && p.as_ref() == Some(properties) && t == replacement)
            {
                return Err(failure());
            }
        }
    }
    let old_marks = bookmarks::index(part, &old, limits.max_tag_occurrences)?;
    let new_marks = bookmarks::index(part, &new, limits.max_tag_occurrences)?;
    if old_marks.len() != new_marks.len() {
        return Err(failure());
    }
    for (a, b) in old_marks.iter().zip(&new_marks) {
        if a.record.id != b.record.id
            || a.record.name != b.record.name
            || before[a.start.range()] != after[b.start.range()]
            || before[a.end.range()] != after[b.end.range()]
            || a.record.start.as_ref().map(|p| p.paragraph)
                != b.record.start.as_ref().map(|p| p.paragraph)
            || a.record.end.as_ref().map(|p| p.paragraph)
                != b.record.end.as_ref().map(|p| p.paragraph)
        {
            return Err(failure());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_output_rejects_wrong_text_format_location_or_bookmark() {
        let before = format!(
            "<w:document xmlns:w='{}'><w:body><w:p><w:bookmarkStart w:id='0' w:name='field'/><w:r><w:t>abc</w:t></w:r><w:bookmarkEnd w:id='0'/></w:p></w:body></w:document>",
            xml::W
        );
        let after=before.replace("<w:r><w:t>abc</w:t></w:r>","<w:r><w:t>a</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>XY</w:t></w:r><w:r><w:t>c</w:t></w:r>");
        let expected = BTreeMap::from([(
            0,
            vec![ExpectedEdit {
                range: 1..2,
                replacement: "XY".into(),
                properties_sha256: Some(sha256(b"<w:rPr><w:b/></w:rPr>")),
            }],
        )]);
        validate(
            "word/document.xml",
            &before,
            after.as_bytes(),
            &expected,
            &Limits::default(),
        )
        .unwrap();
        for bad in [
            after.replace(">XY<", ">XZ<"),
            after.replace("<w:b/>", "<w:i/>"),
            after.replace(
                "<w:r><w:t>a</w:t></w:r><w:r><w:rPr><w:b/></w:rPr>",
                "<w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t></w:r><w:r>",
            ),
            after.replace("w:name='field'", "w:name='other'"),
            after.replace("</w:body>", "<w:p/></w:body>"),
        ] {
            assert!(
                validate(
                    "word/document.xml",
                    &before,
                    bad.as_bytes(),
                    &expected,
                    &Limits::default()
                )
                .is_err()
            );
        }
    }
}
