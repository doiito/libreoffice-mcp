//! Picture controls retain the original frame, positioning and wrapping bytes.
use super::{Binding, Frame};
use crate::{
    ChangeKind, Error,
    model::reject,
    patch::{self, Patch},
    xml,
};
use roxmltree::Node;
use serde::{Deserialize, Serialize};
pub(crate) const WP: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
pub(crate) const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(crate) const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
pub(crate) const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PictureMeta {
    pub layout: String,
    pub extent_emu: (u64, u64),
    pub picture_extent_emu: (u64, u64),
    pub relationship_id: String,
    pub crop_reset: bool,
}
pub(crate) struct Picture<'a, 'i> {
    pub run: Node<'a, 'i>,
    pub meta: PictureMeta,
    blip: Node<'a, 'i>,
    doc_pr: Node<'a, 'i>,
    c_nv_pr: Node<'a, 'i>,
    rects: Vec<Node<'a, 'i>>,
    tile: Option<Node<'a, 'i>>,
}
fn fail() -> Error {
    reject(
        "IMAGE_TEMPLATE",
        "picture control has unsupported, incomplete or ambiguous DrawingML",
    )
}
fn exactly<'a, 'i>(mut nodes: impl Iterator<Item = Node<'a, 'i>>) -> Result<Node<'a, 'i>, Error> {
    let first = nodes.next().ok_or_else(fail)?;
    if nodes.next().is_some() {
        Err(fail())
    } else {
        Ok(first)
    }
}
fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, name: &str) -> Result<Node<'a, 'i>, Error> {
    exactly(node.children().filter(|n| xml::is(*n, ns, name)))
}
fn extent(node: Node<'_, '_>) -> Result<(u64, u64), Error> {
    let w = node
        .attribute("cx")
        .and_then(|s| s.parse().ok())
        .ok_or_else(fail)?;
    let h = node
        .attribute("cy")
        .and_then(|s| s.parse().ok())
        .ok_or_else(fail)?;
    super::value::validate_extent(w, h).map_err(|_| fail())?;
    Ok((w, h))
}
pub(crate) fn inspect<'a, 'i>(
    control: Node<'a, 'i>,
    content: Node<'a, 'i>,
) -> Result<Picture<'a, 'i>, Error> {
    let drawing = exactly(
        content
            .descendants()
            .filter(|n| xml::is(*n, xml::W, "drawing")),
    )?;
    let run = drawing
        .parent()
        .filter(|n| xml::is(*n, xml::W, "r"))
        .ok_or_else(fail)?;
    if content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "r"))
        .count()
        != 1
    {
        return Err(fail());
    }
    let parent = control.parent().ok_or_else(fail)?;
    let inline = control.ancestors().skip(1).any(|n| xml::is(n, xml::W, "p"));
    let paragraphs = content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "p"))
        .count();
    let cells = content
        .descendants()
        .filter(|n| xml::is(*n, xml::W, "tc"))
        .count();
    if xml::is(parent, xml::W, "r")
        || (inline && (paragraphs > 0 || cells > 0))
        || paragraphs > 1
        || cells > 1
        || (cells > 0 && !xml::is(parent, xml::W, "tr"))
        || (xml::is(parent, xml::W, "tr") && (cells != 1 || paragraphs != 1))
        || (!inline && cells == 0 && paragraphs != 1)
    {
        return Err(fail());
    }
    for n in content.descendants().skip(1).filter(|n| n.is_element()) {
        if n == drawing || n.ancestors().any(|a| a == drawing) {
            continue;
        }
        if n.ancestors().take_while(|a| *a != content).any(|a| {
            xml::is(a, xml::W, "pPr") || xml::is(a, xml::W, "rPr") || xml::is(a, xml::W, "tcPr")
        }) {
            continue;
        }
        if n.tag_name().namespace() != Some(xml::W)
            || !matches!(
                n.tag_name().name(),
                "p" | "pPr"
                    | "r"
                    | "rPr"
                    | "tc"
                    | "tcPr"
                    | "proofErr"
                    | "bookmarkStart"
                    | "bookmarkEnd"
                    | "t"
            )
            || (xml::is(n, xml::W, "t") && n.text().is_some_and(|s| !s.is_empty()))
        {
            return Err(fail());
        }
    }
    let container = exactly(drawing.children().filter(|n| n.is_element()))?;
    if !xml::is(container, WP, "inline") && !xml::is(container, WP, "anchor") {
        return Err(fail());
    }
    let display = extent(child(container, WP, "extent")?)?;
    let doc_pr = child(container, WP, "docPr")?;
    if doc_pr
        .attribute("id")
        .and_then(|s| s.parse::<u32>().ok())
        .is_none()
    {
        return Err(fail());
    }
    let graphic = child(container, A, "graphic")?;
    let data = child(graphic, A, "graphicData")?;
    if data.attribute("uri") != Some(PIC) {
        return Err(fail());
    }
    let picture = exactly(data.children().filter(|n| n.is_element()))?;
    if !xml::is(picture, PIC, "pic") {
        return Err(fail());
    }
    let c_nv_pr = child(child(picture, PIC, "nvPicPr")?, PIC, "cNvPr")?;
    if c_nv_pr
        .attribute("id")
        .and_then(|s| s.parse::<u32>().ok())
        .is_none()
    {
        return Err(fail());
    }
    let fill = child(picture, PIC, "blipFill")?;
    let blip = child(fill, A, "blip")?;
    let relationship_id = blip
        .attribute((R, "embed"))
        .filter(|s| !s.is_empty())
        .ok_or_else(fail)?;
    if blip.attribute((R, "link")).is_some()
        || picture.descendants().filter(|n| *n != blip).any(|n| {
            n.is_element()
                && (n.attribute((R, "embed")).is_some() || n.attribute((R, "link")).is_some())
        })
    {
        return Err(fail());
    }
    let picture_extent =
        extent(child(child(picture, PIC, "spPr")?, A, "xfrm").and_then(|n| child(n, A, "ext"))?)?;
    let source_rects = fill
        .children()
        .filter(|n| xml::is(*n, A, "srcRect"))
        .collect::<Vec<_>>();
    let stretches = fill
        .children()
        .filter(|n| xml::is(*n, A, "stretch"))
        .collect::<Vec<_>>();
    let tiles = fill
        .children()
        .filter(|n| xml::is(*n, A, "tile"))
        .collect::<Vec<_>>();
    if source_rects.len() > 1 || stretches.len() + tiles.len() != 1 {
        return Err(fail());
    }
    let mut rects = source_rects;
    if let Some(stretch) = stretches.first() {
        rects.push(child(*stretch, A, "fillRect")?);
    }
    let tile = tiles.first().copied();
    let crop_reset = tile.is_some()
        || rects.iter().any(|n| {
            n.attributes().any(|a| {
                matches!(a.name(), "l" | "t" | "r" | "b")
                    && !matches!(a.value().trim(), "0" | "+0" | "-0" | "0%")
            })
        });
    Ok(Picture {
        run,
        meta: PictureMeta {
            layout: container.tag_name().name().into(),
            extent_emu: display,
            picture_extent_emu: picture_extent,
            relationship_id: relationship_id.into(),
            crop_reset,
        },
        blip,
        doc_pr,
        c_nv_pr,
        rects,
        tile,
    })
}
impl Picture<'_, '_> {
    pub(crate) fn frame(&self) -> Frame {
        Frame {
            extent: self.meta.extent_emu,
            picture_extent: self.meta.picture_extent_emu,
            crop_reset: self.meta.crop_reset,
        }
    }
    pub(crate) fn patches(&self, source: &str, binding: &Binding) -> Result<Vec<Patch>, Error> {
        let mut out = vec![patch::attributes(
            self.blip,
            source,
            &[(R, "embed", &binding.audit.relationship_id)],
            ChangeKind::Image,
        )];
        for (node, id) in [
            (self.doc_pr, binding.doc_pr),
            (self.c_nv_pr, binding.c_nv_pr),
        ] {
            let attr = node.attribute_node("id").ok_or_else(fail)?;
            out.push(Patch::new(
                attr.range_value(),
                id.to_string(),
                ChangeKind::Image,
            ));
        }
        for n in &self.rects {
            if !n.attributes().any(|a| {
                matches!(a.name(), "l" | "t" | "r" | "b")
                    && !matches!(a.value().trim(), "0" | "+0" | "-0" | "0%")
            }) {
                continue;
            }
            let tag = patch::qname(*n, source);
            out.push(Patch::new(
                n.range(),
                format!(
                    "<{tag}{} l=\"0\" t=\"0\" r=\"0\" b=\"0\"/>",
                    patch::bindings(*n)
                ),
                ChangeKind::Image,
            ));
        }
        if let Some(tile) = self.tile {
            out.push(Patch::new(
                tile.range(),
                format!("<lomcpa:stretch xmlns:lomcpa=\"{A}\"><lomcpa:fillRect/></lomcpa:stretch>"),
                ChangeKind::Image,
            ));
        }
        Ok(out)
    }
}
pub(crate) fn inline(binding: &Binding) -> String {
    let (cx, cy) = binding.audit.extent_emu;
    let id = binding.doc_pr;
    let picture_id = binding.c_nv_pr;
    let rel = xml::escape(&binding.audit.relationship_id);
    format!(
        "<lomcpw:drawing xmlns:lomcpw=\"{}\" xmlns:wp=\"{WP}\" xmlns:a=\"{A}\" xmlns:pic=\"{PIC}\" xmlns:r=\"{R}\"><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:docPr id=\"{id}\" name=\"lomcp-image-{id}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri=\"{PIC}\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"{picture_id}\" name=\"lomcp-image-{id}.png\"/><pic:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></pic:cNvPicPr></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rel}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></lomcpw:drawing>",
        xml::W
    )
}
