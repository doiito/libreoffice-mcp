//! Fresh typed block fragments using only the document's existing definitions.
use crate::{Error, Limits, Package, document, document_create, images, model::reject, patch, xml};
use std::collections::{BTreeMap, BTreeSet};

fn unsupported() -> Error {
    reject(
        "EDIT_UNSUPPORTED",
        "missing or ambiguous existing style/numbering definitions",
    )
}
fn definition<'a>(
    package: &'a Package,
    kind: &str,
    limits: &Limits,
) -> Result<Option<(&'a str, &'a [u8])>, Error> {
    let Some(bytes) = package.part("word/_rels/document.xml.rels") else {
        return Ok(None);
    };
    let doc = xml::parse("word/_rels/document.xml.rels", bytes, limits)?;
    let expected =
        format!("http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}");
    let mut name = None;
    for rel in doc.root_element().children().filter(|n| {
        xml::is(*n, xml::REL, "Relationship") && n.attribute("Type") == Some(expected.as_str())
    }) {
        if name.is_some() || rel.attribute("TargetMode").is_some_and(|m| m != "Internal") {
            return Err(unsupported());
        }
        name = Some(
            images::resolve_part(
                "word/document.xml",
                rel.attribute("Target").ok_or_else(unsupported)?,
            )
            .map_err(|_| unsupported())?,
        );
    }
    name.map(|name| {
        package
            .parts
            .get_key_value(&name)
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .ok_or_else(unsupported)
    })
    .transpose()
}

pub(crate) struct Context {
    styles: BTreeMap<String, usize>,
    numbering: BTreeMap<String, Vec<String>>,
}
impl Context {
    pub(crate) fn new(
        package: &Package,
        needs_styles: bool,
        needs_lists: bool,
        limits: &Limits,
    ) -> Result<Self, Error> {
        let mut this = Self {
            styles: BTreeMap::new(),
            numbering: BTreeMap::new(),
        };
        if needs_styles && let Some((part, bytes)) = definition(package, "styles", limits)? {
            let doc = xml::parse(part, bytes, limits)?;
            if !xml::is(doc.root_element(), xml::W, "styles") {
                return Err(unsupported());
            }
            for n in doc
                .root_element()
                .children()
                .filter(|n| xml::is(*n, xml::W, "style"))
            {
                if document::attr(n, "type") == Some("paragraph")
                    && let Some(id) = document::attr(n, "styleId")
                {
                    *this.styles.entry(id.into()).or_default() += 1;
                }
            }
        }
        if needs_lists && let Some((part, bytes)) = definition(package, "numbering", limits)? {
            let doc = xml::parse(part, bytes, limits)?;
            if !xml::is(doc.root_element(), xml::W, "numbering") {
                return Err(unsupported());
            }
            let mut ids = BTreeSet::new();
            for num in doc
                .root_element()
                .children()
                .filter(|n| xml::is(*n, xml::W, "num"))
            {
                let id = document::attr(num, "numId").ok_or_else(unsupported)?;
                let numeric = id.parse::<u32>().map_err(|_| unsupported())?;
                if numeric == 0 || !ids.insert(numeric) {
                    return Err(unsupported());
                }
                let children: Vec<_> = num.children().filter(|n| n.is_element()).collect();
                if children.len() != 1 || !xml::is(children[0], xml::W, "abstractNumId") {
                    continue;
                }
                let Some(abstract_id) = document::attr(children[0], "val") else {
                    continue;
                };
                let definitions: Vec<_> = doc
                    .root_element()
                    .children()
                    .filter(|n| {
                        xml::is(*n, xml::W, "abstractNum")
                            && document::attr(*n, "abstractNumId") == Some(abstract_id)
                    })
                    .collect();
                if definitions.len() != 1 {
                    return Err(unsupported());
                }
                let abstract_num = definitions[0];
                if abstract_num
                    .children()
                    .any(|n| xml::is(n, xml::W, "numStyleLink") || xml::is(n, xml::W, "styleLink"))
                {
                    continue;
                }
                let levels: Vec<_> = abstract_num
                    .children()
                    .filter(|n| xml::is(*n, xml::W, "lvl"))
                    .collect();
                if levels.len() != 1 || document::attr(levels[0], "ilvl") != Some("0") {
                    continue;
                }
                let formats: Vec<_> = levels[0]
                    .children()
                    .filter(|n| xml::is(*n, xml::W, "numFmt"))
                    .collect();
                if formats.len() != 1 {
                    continue;
                }
                if let Some(kind @ ("bullet" | "decimal")) = document::attr(formats[0], "val") {
                    this.numbering
                        .entry(kind.into())
                        .or_default()
                        .push(id.into());
                }
            }
        }
        Ok(this)
    }
    pub(crate) fn render(
        &self,
        blocks: &[document_create::Block],
        depth: usize,
        limits: &Limits,
    ) -> Result<String, Error> {
        document_create::validate_fragment(blocks, depth)?;
        if blocks.is_empty() {
            return Ok(String::new());
        }
        let body = document_create::blocks_xml(blocks, false);
        let source = format!("<fragment xmlns:w=\"{}\">{body}</fragment>", xml::W);
        let doc = xml::parse("fragment.xml", source.as_bytes(), limits)?;
        let mut changes = Vec::new();
        for node in doc.root_element().children().filter(|n| n.is_element()) {
            let at = patch::opening_end(node, &source) - 1;
            changes.push((at..at, format!(" xmlns:w=\"{}\"", xml::W)));
        }
        for node in doc.descendants().filter(|n| n.is_element()) {
            if xml::is(node, xml::W, "pStyle") {
                let name = document::attr(node, "val").ok_or_else(unsupported)?;
                if name == "Normal" {
                    changes.push((node.range(), String::new()));
                } else if self.styles.get(name) != Some(&1) {
                    return Err(unsupported());
                }
            } else if xml::is(node, xml::W, "numId") {
                let kind = if document::attr(node, "val") == Some("1") {
                    "bullet"
                } else {
                    "decimal"
                };
                let ids = self
                    .numbering
                    .get(kind)
                    .filter(|v| v.len() == 1)
                    .ok_or_else(unsupported)?;
                let attribute = node
                    .attribute_node((xml::W, "val"))
                    .ok_or_else(unsupported)?;
                changes.push((attribute.range_value(), xml::escape(&ids[0])));
            }
        }
        changes.sort_by_key(|(r, _)| (r.start, r.end));
        let mut out = String::new();
        let mut cursor = source.find('>').expect("generated wrapper") + 1;
        for (range, text) in changes {
            out.push_str(&source[cursor..range.start]);
            out.push_str(&text);
            cursor = range.end;
        }
        out.push_str(&source[cursor..source.len() - "</fragment>".len()]);
        if out.len() > limits.max_part_bytes {
            return Err(reject("OUTPUT_SIZE", "block fragment exceeds part budget"));
        }
        Ok(out)
    }
}

pub(crate) fn requirements(blocks: &[document_create::Block]) -> (bool, bool) {
    let mut styles = false;
    let mut lists = false;
    for block in blocks {
        match block {
            document_create::Block::Paragraph(p) => {
                styles |= !matches!(p.style, document_create::ParagraphStyle::Normal);
                lists |= p.list.is_some();
            }
            document_create::Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        let (s, l) = requirements(&cell.blocks);
                        styles |= s;
                        lists |= l;
                    }
                }
            }
        }
    }
    (styles, lists)
}
