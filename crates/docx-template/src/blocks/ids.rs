//! Fresh clone identifiers are allocated against all XML parts of the package.
use crate::{
    ChangeKind, Error, Limits, Package,
    patch::{self, Patch},
    xml,
};
use roxmltree::{Attribute, Node};
use std::collections::BTreeSet;

const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const WP14: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing";
const PICTURE: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const SHAPE: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const GROUP: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
const OFFICE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MAX_NEW_IDS: usize = 100_000;

#[derive(Clone, Copy)]
enum Format {
    Unsigned,
    Signed,
    Hex,
}
fn format(node: Node<'_, '_>, attr: Attribute<'_, '_>) -> Option<Format> {
    let ns = node.tag_name().namespace();
    if attr.namespace().is_none()
        && attr.name() == "id"
        && ((ns == Some(WP) && node.tag_name().name() == "docPr")
            || ([PICTURE, DRAWING, SHAPE, GROUP]
                .iter()
                .any(|n| ns == Some(*n))
                && node.tag_name().name() == "cNvPr"))
    {
        Some(Format::Unsigned)
    } else if xml::is(node, xml::W, "id")
        && node.parent().is_some_and(|n| xml::is(n, xml::W, "sdtPr"))
        && attr.namespace() == Some(xml::W)
        && attr.name() == "val"
    {
        Some(Format::Signed)
    } else if (xml::is(node, xml::W, "p")
        && attr.namespace() == Some(xml::W14)
        && matches!(attr.name(), "paraId" | "textId"))
        || (ns == Some(WP)
            && matches!(node.tag_name().name(), "anchor" | "inline")
            && attr.namespace() == Some(WP14)
            && matches!(attr.name(), "anchorId" | "editId"))
    {
        Some(Format::Hex)
    } else {
        None
    }
}
fn number(value: &str, format: Format) -> Result<Option<u32>, ()> {
    let value = value.trim();
    match format {
        Format::Unsigned => value.parse::<u32>().map(Some).map_err(|_| ()),
        Format::Signed => value
            .parse::<i32>()
            .map(|n| u32::try_from(n).ok())
            .map_err(|_| ()),
        Format::Hex if value.len() == 8 && value.bytes().all(|b| b.is_ascii_hexdigit()) => {
            u32::from_str_radix(value, 16).map(Some).map_err(|_| ())
        }
        Format::Hex => Err(()),
    }
}

pub(crate) fn supported(node: Node<'_, '_>) -> bool {
    if node.tag_name().namespace() == Some("urn:schemas-microsoft-com:vml") {
        return false;
    }
    if ((node.tag_name().namespace() == Some(WP) && node.tag_name().name() == "docPr")
        || ([PICTURE, DRAWING, SHAPE, GROUP]
            .iter()
            .any(|n| node.tag_name().namespace() == Some(*n))
            && node.tag_name().name() == "cNvPr"))
        && node.attribute_node("id").is_none()
    {
        return false;
    }
    if xml::is(node, xml::W, "id")
        && node.parent().is_some_and(|n| xml::is(n, xml::W, "sdtPr"))
        && node.attribute_node((xml::W, "val")).is_none()
    {
        return false;
    }
    for attr in node.attributes() {
        if let Some(kind) = format(node, attr) {
            if number(attr.value(), kind).is_err() {
                return false;
            }
        } else if (attr.name() == "id"
            && attr.namespace() != Some(OFFICE_REL)
            && !(attr.namespace() == Some(xml::W)
                && (xml::is(node, xml::W, "bookmarkStart")
                    || xml::is(node, xml::W, "bookmarkEnd"))))
            || matches!(
                attr.name(),
                "spid" | "anchorId" | "editId" | "paraId" | "textId"
            )
        {
            return false;
        }
    }
    true
}

pub(crate) struct Allocator {
    occupied: BTreeSet<u32>,
    fresh: BTreeSet<u32>,
    next: u32,
}
impl Allocator {
    pub(crate) fn new(package: &Package, limits: &Limits) -> Result<Self, Error> {
        let mut occupied = BTreeSet::new();
        for (part, bytes) in &package.parts {
            if !part.ends_with(".xml") && !part.ends_with(".rels") {
                continue;
            }
            let doc = xml::parse(part, bytes, limits)?;
            for node in doc.descendants().filter(|n| n.is_element()) {
                for attr in node.attributes() {
                    if let Some(kind) = format(node, attr)
                        && let Ok(Some(id)) = number(attr.value(), kind)
                    {
                        occupied.insert(id);
                        if occupied.len() > limits.max_xml_nodes as usize {
                            return Err(crate::model::reject(
                                "XML_NODE_LIMIT",
                                "global identifier inventory exceeds node budget",
                            ));
                        }
                    }
                }
            }
        }
        Ok(Self {
            occupied,
            fresh: BTreeSet::new(),
            next: 1,
        })
    }
    pub(crate) fn allocate(&mut self) -> Result<u32, Error> {
        if self.fresh.len() >= MAX_NEW_IDS {
            return Err(crate::model::reject(
                "OUTPUT_SIZE",
                "clone identifier budget exceeded",
            ));
        }
        while self.occupied.contains(&self.next) {
            self.next = self
                .next
                .checked_add(1)
                .filter(|n| *n <= i32::MAX as u32)
                .ok_or_else(|| {
                    crate::model::reject("OUTPUT_SIZE", "clone identifier space exhausted")
                })?;
        }
        let id = self.next;
        self.occupied.insert(id);
        self.fresh.insert(id);
        Ok(id)
    }
    /// `source` includes a temporary namespace wrapper. Nested clone IDs were
    /// already allocated uniquely and are left intact by an enclosing clone.
    pub(crate) fn rewrite(
        &mut self,
        part: &str,
        source: &str,
        limits: &Limits,
    ) -> Result<(Vec<u8>, usize, usize), Error> {
        let doc = xml::parse(part, source.as_bytes(), limits)?;
        let (mut patches, mut bookmarks, mut reassigned) = (Vec::new(), 0, 0);
        for node in doc.descendants().filter(|n| n.is_element()) {
            if xml::is(node, xml::W, "bookmarkStart") || xml::is(node, xml::W, "bookmarkEnd") {
                if xml::is(node, xml::W, "bookmarkStart") {
                    bookmarks += 1;
                }
                patches.push(Patch::new(node.range(), "", ChangeKind::BlockExpansion));
                continue;
            }
            if !supported(node) {
                return Err(crate::model::reject(
                    "BLOCK_UNSUPPORTED",
                    "clone has unsupported or malformed unique identifiers",
                ));
            }
            for attr in node.attributes() {
                let Some(kind) = format(node, attr) else {
                    continue;
                };
                if number(attr.value(), kind)
                    .ok()
                    .flatten()
                    .is_some_and(|n| self.fresh.contains(&n))
                {
                    continue;
                }
                let id = self.allocate()?;
                let value = if matches!(kind, Format::Hex) {
                    format!("{id:08X}")
                } else {
                    id.to_string()
                };
                patches.push(Patch::new(
                    attr.range_value(),
                    value,
                    ChangeKind::BlockExpansion,
                ));
                reassigned += 1;
            }
        }
        let (bytes, _) = patch::apply(part, source, patches, limits)?;
        Ok((bytes, bookmarks, reassigned))
    }
}
