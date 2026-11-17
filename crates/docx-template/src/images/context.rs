//! One package-wide image/clone identity inventory and append-only asset journal.
use super::{ImageFit, ImageValue, append, normalize};
use crate::{Error, FillOptions, Package, blocks::ids, model::reject, sha256, xml};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const IMAGE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const MAX_GENERATED_PIXELS: u64 = 64_000_000;
const MAX_MEDIA_BYTES: usize = 64 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageAudit {
    pub license_note: String,
    pub source_sha256: String,
    pub normalized_sha256: String,
    pub input_format: String,
    pub input_pixels: (u32, u32),
    pub image_pixels: (u32, u32),
    pub extent_emu: (u64, u64),
    pub picture_extent_emu: (u64, u64),
    pub fit: ImageFit,
    pub media_part: String,
    pub relationship_part: String,
    pub relationship_id: String,
    pub crop_reset: bool,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImagePartKind {
    Media,
    Relationships,
    ContentTypes,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImagePackageChange {
    pub part: String,
    pub kind: ImagePartKind,
    pub added: bool,
    pub before_sha256: Option<String>,
    pub after_sha256: String,
    pub appended_entries: usize,
}
pub(crate) struct Frame {
    pub extent: (u64, u64),
    pub picture_extent: (u64, u64),
    pub crop_reset: bool,
}
pub(crate) struct Binding {
    pub audit: ImageAudit,
    pub doc_pr: u32,
    pub c_nv_pr: u32,
}
#[derive(Default)]
struct Relationships {
    used: BTreeSet<String>,
    valid: bool,
    next: usize,
    added: BTreeMap<String, String>,
}
#[derive(Clone)]
struct Prepared {
    media: String,
    sha256: String,
    width: u32,
    height: u32,
}
type CacheKey = (String, u64, u64, ImageFit);
pub(crate) struct Context {
    pub(crate) ids: ids::Allocator,
    parts: BTreeSet<String>,
    rels: BTreeMap<String, Relationships>,
    cache: BTreeMap<CacheKey, Prepared>,
    assets: BTreeMap<String, Vec<u8>>,
    media_by_hash: BTreeMap<String, String>,
    media_bytes: usize,
    pixels: u64,
    serial: usize,
}
impl Context {
    pub(crate) fn new(package: &Package, options: &FillOptions) -> Result<Self, Error> {
        let mut rels = BTreeMap::new();
        let mut parts: BTreeSet<String> = package
            .parts
            .keys()
            .map(|p| p.to_ascii_lowercase())
            .collect();
        for (name, bytes) in &package.parts {
            if !name.ends_with(".rels") {
                continue;
            }
            let doc = xml::parse(name, bytes, &options.limits)?;
            let root = doc.root_element();
            let mut state = Relationships {
                valid: xml::is(root, xml::REL, "Relationships"),
                next: 1,
                ..Default::default()
            };
            let source = if name == "_rels/.rels" {
                String::new()
            } else {
                name.rsplit_once("/_rels/")
                    .map(|(p, n)| format!("{p}/{}", n.trim_end_matches(".rels")))
                    .unwrap_or_default()
            };
            for n in root.children().filter(|n| n.is_element()) {
                if n.attribute("TargetMode") != Some("External")
                    && let Some(target) = n.attribute("Target")
                    && let Ok(target) = append::resolve(&source, target)
                {
                    parts.insert(target.to_ascii_lowercase());
                }

                let id = n.attribute("Id").unwrap_or("");
                state.valid &= xml::is(n, xml::REL, "Relationship")
                    && !id.is_empty()
                    && state.used.insert(id.into());
            }
            rels.insert(name.clone(), state);
        }
        // Reserve every original relationship reference, including dangling
        // IDs, so adding an image never revives an unrelated old reference.
        for (part, bytes) in &package.parts {
            if crate::classify_part(part) != crate::PartClass::Core {
                continue;
            }
            let doc = xml::parse(part, bytes, &options.limits)?;
            let state = rels
                .entry(relationship_part(part)?)
                .or_insert_with(|| Relationships {
                    valid: true,
                    next: 1,
                    ..Default::default()
                });
            for attr in doc
                .descendants()
                .filter(|n| n.is_element())
                .flat_map(|n| n.attributes())
            {
                if attr.namespace() == Some(super::geometry::R) {
                    state.used.insert(attr.value().to_owned());
                }
            }
        }
        if rels.values().map(|r| r.used.len()).sum::<usize>()
            > options.limits.max_xml_nodes as usize
        {
            return Err(reject(
                "XML_NODE_LIMIT",
                "global relationship reference inventory exceeds node limit",
            ));
        }
        if let Some(bytes) = package.part("[Content_Types].xml") {
            let doc = xml::parse("[Content_Types].xml", bytes, &options.limits)?;
            for n in doc
                .root_element()
                .children()
                .filter(|n| xml::is(*n, xml::CT, "Override"))
            {
                if let Some(part) = n.attribute("PartName")
                    && let Ok(part) = append::resolve("", part)
                {
                    parts.insert(part.to_ascii_lowercase());
                }
            }
        }
        Ok(Self {
            ids: ids::Allocator::new(package, &options.limits)?,
            parts,
            rels,
            cache: BTreeMap::new(),
            assets: BTreeMap::new(),
            media_by_hash: BTreeMap::new(),
            media_bytes: 0,
            pixels: 0,
            serial: 0,
        })
    }
    pub(crate) fn bind(
        &mut self,
        part: &str,
        image: &ImageValue,
        frame: Frame,
    ) -> Result<Binding, Error> {
        super::value::validate_extent(frame.extent.0, frame.extent.1)?;
        super::value::validate_extent(frame.picture_extent.0, frame.picture_extent.1)?;
        if image.extent().is_some_and(|v| v != frame.extent) {
            return Err(Error::Value(
                "image request dimensions conflict with the existing frame".into(),
            ));
        }
        let (mut a, mut b) = frame.picture_extent;
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let key = (
            image.source_sha256().into(),
            frame.picture_extent.0 / a,
            frame.picture_extent.1 / a,
            image.fit(),
        );
        let prepared = if let Some(found) = self.cache.get(&key) {
            found.clone()
        } else {
            let (w, h) = normalize::canvas(image, frame.picture_extent)?;
            self.pixels = self.pixels.saturating_add(u64::from(w) * u64::from(h));
            if self.pixels > MAX_GENERATED_PIXELS {
                return Err(reject(
                    "OUTPUT_SIZE",
                    "image normalization work exceeds pixel budget",
                ));
            }
            let normalized = normalize::normalize(
                image,
                frame.picture_extent,
                MAX_MEDIA_BYTES.saturating_sub(self.media_bytes),
            )?;
            let media = if let Some(name) = self.media_by_hash.get(&normalized.sha256) {
                name.clone()
            } else {
                let name = loop {
                    self.serial += 1;
                    let name = format!("word/media/lomcp-image-{}.png", self.serial);
                    if self.parts.insert(name.clone()) {
                        break name;
                    }
                };
                self.media_bytes += normalized.bytes.len();
                self.assets.insert(name.clone(), normalized.bytes);
                self.media_by_hash
                    .insert(normalized.sha256.clone(), name.clone());
                name
            };
            let prepared = Prepared {
                media,
                sha256: normalized.sha256,
                width: normalized.width,
                height: normalized.height,
            };
            self.cache.insert(key, prepared.clone());
            prepared
        };
        let relationship_part = relationship_part(part)?;
        let rels = self
            .rels
            .entry(relationship_part.clone())
            .or_insert_with(|| Relationships {
                valid: true,
                next: 1,
                ..Default::default()
            });
        if !rels.valid {
            return Err(reject(
                "IMAGE_PACKAGE",
                "image source relationship declarations are malformed or duplicated",
            ));
        }
        let relationship_id = if let Some(id) = rels.added.get(&prepared.media) {
            id.clone()
        } else {
            let id = loop {
                let id = format!("rId{}", rels.next);
                rels.next += 1;
                if rels.used.insert(id.clone()) {
                    break id;
                }
            };
            rels.added.insert(prepared.media.clone(), id.clone());
            id
        };
        let audit = ImageAudit {
            license_note: image.license_note().into(),
            source_sha256: image.source_sha256().into(),
            normalized_sha256: prepared.sha256,
            input_format: image.source_format().into(),
            input_pixels: image.dimensions(),
            image_pixels: (prepared.width, prepared.height),
            extent_emu: frame.extent,
            picture_extent_emu: frame.picture_extent,
            fit: image.fit(),
            media_part: prepared.media,
            relationship_part,
            relationship_id,
            crop_reset: frame.crop_reset,
        };
        Ok(Binding {
            audit,
            doc_pr: self.ids.allocate()?,
            c_nv_pr: self.ids.allocate()?,
        })
    }
    pub(crate) fn finish(
        self,
        original: &Package,
        modified: &mut Package,
        options: &FillOptions,
    ) -> Result<Vec<ImagePackageChange>, Error> {
        if self.assets.is_empty() {
            return Ok(Vec::new());
        }
        let mut changes = Vec::new();
        for (name, bytes) in self.assets {
            if original.parts.contains_key(&name) || modified.parts.contains_key(&name) {
                return Err(Error::Invariant(
                    "new image media would overwrite an existing part".into(),
                ));
            }
            changes.push(ImagePackageChange {
                part: name.clone(),
                kind: ImagePartKind::Media,
                added: true,
                before_sha256: None,
                after_sha256: sha256(&bytes),
                appended_entries: 0,
            });
            modified.parts.insert(name, bytes);
        }
        for (name, rels) in self.rels {
            if rels.added.is_empty() {
                continue;
            }
            let mut entries = String::new();
            for (media, id) in &rels.added {
                let target = media
                    .strip_prefix("word/")
                    .ok_or_else(|| Error::Invariant("new image media outside word parts".into()))?;
                entries.push_str(&format!("<lomcpr:Relationship xmlns:lomcpr=\"{}\" Id=\"{}\" Type=\"{}\" Target=\"{}\"/>",xml::REL,xml::escape(id),IMAGE_REL,xml::escape(target)));
            }
            let empty = format!("<Relationships xmlns=\"{}\"/>", xml::REL);
            let before = original.part(&name);
            let updated = append::nodes(
                &name,
                before.unwrap_or(empty.as_bytes()),
                append::Kind::Relationships,
                &entries,
                &options.limits,
            )?;
            changes.push(ImagePackageChange {
                part: name.clone(),
                kind: ImagePartKind::Relationships,
                added: before.is_none(),
                before_sha256: before.map(sha256),
                after_sha256: sha256(&updated),
                appended_entries: rels.added.len(),
            });
            modified.parts.insert(name, updated);
        }
        let name = "[Content_Types].xml";
        let before = original
            .part(name)
            .ok_or_else(|| reject("IMAGE_PACKAGE", "missing content types"))?;
        let doc = xml::parse(name, before, &options.limits)?;
        let mut defaults = BTreeMap::new();
        let mut overrides = BTreeMap::new();
        for n in doc.root_element().children().filter(|n| n.is_element()) {
            if xml::is(n, xml::CT, "Default") {
                let extension = n.attribute("Extension").unwrap_or("").to_ascii_lowercase();
                let content_type = n.attribute("ContentType").unwrap_or("");
                if extension.is_empty()
                    || content_type.is_empty()
                    || defaults.insert(extension, content_type).is_some()
                {
                    return Err(reject(
                        "IMAGE_PACKAGE",
                        "duplicate or invalid content type default",
                    ));
                }
            } else if xml::is(n, xml::CT, "Override") {
                let part = n
                    .attribute("PartName")
                    .and_then(|p| append::resolve("", p).ok())
                    .ok_or_else(|| reject("IMAGE_PACKAGE", "invalid content type override URI"))?;
                let mime = n
                    .attribute("ContentType")
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| reject("IMAGE_PACKAGE", "missing content type override"))?;
                if overrides.insert(part.to_ascii_lowercase(), mime).is_some() {
                    return Err(reject("IMAGE_PACKAGE", "duplicate content type override"));
                }
            }
        }
        let mut entries = String::new();
        let mut count = 0;
        for change in changes.iter().filter(|c| c.added) {
            let (extension, mime) = match change.kind {
                ImagePartKind::Media => ("png", "image/png"),
                ImagePartKind::Relationships => (
                    "rels",
                    "application/vnd.openxmlformats-package.relationships+xml",
                ),
                ImagePartKind::ContentTypes => continue,
            };
            if let Some(existing) = overrides.get(&change.part.to_ascii_lowercase()) {
                if *existing != mime {
                    return Err(reject(
                        "IMAGE_PACKAGE",
                        "existing override contradicts a new image package part",
                    ));
                }
                continue;
            }
            match defaults.get(extension) {
                Some(existing) if *existing == mime => (),
                None => {
                    entries.push_str(&format!("<lomcpct:Default xmlns:lomcpct=\"{}\" Extension=\"{extension}\" ContentType=\"{mime}\"/>",xml::CT));
                    defaults.insert(extension.to_owned(), mime);
                    count += 1;
                }
                Some(_) => {
                    entries.push_str(&format!("<lomcpct:Override xmlns:lomcpct=\"{}\" PartName=\"/{}\" ContentType=\"{mime}\"/>",xml::CT,xml::escape(&change.part)));
                    count += 1;
                }
            }
        }
        if !entries.is_empty() {
            let updated = append::nodes(
                name,
                before,
                append::Kind::ContentTypes,
                &entries,
                &options.limits,
            )?;
            changes.push(ImagePackageChange {
                part: name.into(),
                kind: ImagePartKind::ContentTypes,
                added: false,
                before_sha256: Some(sha256(before)),
                after_sha256: sha256(&updated),
                appended_entries: count,
            });
            modified.parts.insert(name.into(), updated);
        }
        if modified.parts.len() > options.limits.max_parts
            || modified.parts.values().map(Vec::len).sum::<usize>() > options.limits.max_total_bytes
        {
            return Err(reject(
                "OUTPUT_SIZE",
                "image package exceeds output part or byte limits",
            ));
        }
        Ok(changes)
    }
}
pub(super) fn relationship_part(part: &str) -> Result<String, Error> {
    let (parent, name) = part.rsplit_once('/').ok_or_else(|| {
        reject(
            "IMAGE_PACKAGE",
            "image source requires a package story part",
        )
    })?;
    Ok(format!("{parent}/_rels/{name}.rels"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder};
    fn package() -> Package {
        Package {parts:BTreeMap::from([
            ("[Content_Types].xml".into(),format!("<Types xmlns='{}'><Default Extension='xml' ContentType='application/xml'/><Default Extension='rels' ContentType='application/vnd.openxmlformats-package.relationships+xml'/></Types>",xml::CT).into_bytes()),
            ("word/document.xml".into(),format!("<w:document xmlns:w='{}' xmlns:wp='http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing'><w:body><w:p><w:r><w:drawing><wp:docPr id='1' name='existing'/></w:drawing></w:r></w:p></w:body></w:document>",xml::W).into_bytes()),
            ("word/_rels/document.xml.rels".into(),format!("<Relationships xmlns='{}'><Relationship Id='rId1' Type='{}' Target='media/old.png'/></Relationships>",xml::REL,IMAGE_REL).into_bytes()),
            ("word/media/old.png".into(),vec![1,2,3]),
        ]),warnings:Vec::new(),input_sha256:"source".into()}
    }
    fn value() -> ImageValue {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[255, 0, 0, 255], 1, 1, ExtendedColorType::Rgba8)
            .unwrap();
        ImageValue::from_bytes(bytes, "owned".into(), None, ImageFit::Contain).unwrap()
    }
    fn frame() -> Frame {
        Frame {
            extent: (914400, 914400),
            picture_extent: (914400, 914400),
            crop_reset: false,
        }
    }
    #[test]
    fn deduplicates_new_media_but_each_story_owns_its_relationship() {
        let original = package();
        let before = original.parts.clone();
        let options = FillOptions::default();
        let mut ctx = Context::new(&original, &options).unwrap();
        let image = value();
        let a = ctx.bind("word/document.xml", &image, frame()).unwrap();
        let b = ctx.bind("word/header1.xml", &image, frame()).unwrap();
        let again = ctx.bind("word/document.xml", &image, frame()).unwrap();
        assert_eq!(a.audit.media_part, b.audit.media_part);
        assert_eq!(a.audit.relationship_id, again.audit.relationship_id);
        assert_eq!(a.audit.relationship_id, "rId2");
        assert_eq!(b.audit.relationship_id, "rId1");
        assert_ne!(a.doc_pr, again.doc_pr);
        assert_ne!(a.c_nv_pr, b.c_nv_pr);
        let mut output = original.clone();
        let changes = ctx.finish(&original, &mut output, &options).unwrap();
        assert_eq!(
            changes
                .iter()
                .filter(|c| c.kind == ImagePartKind::Media)
                .count(),
            1
        );
        assert_eq!(
            changes
                .iter()
                .filter(|c| c.kind == ImagePartKind::Relationships)
                .count(),
            2
        );
        assert_eq!(original.parts, before);
        assert_eq!(
            output.parts["word/media/old.png"],
            before["word/media/old.png"]
        );
        assert!(output.parts.contains_key("word/_rels/header1.xml.rels"));
        let xml = std::str::from_utf8(&output.parts["word/_rels/document.xml.rels"]).unwrap();
        let old = std::str::from_utf8(&before["word/_rels/document.xml.rels"]).unwrap();
        assert!(xml.starts_with(old.strip_suffix("</Relationships>").unwrap()));
        let ct = std::str::from_utf8(&output.parts["[Content_Types].xml"]).unwrap();
        assert!(ct.contains("Extension=\"png\""));
    }
    #[test]
    fn missing_or_unused_image_never_changes_a_package() {
        let original = package();
        let mut output = original.clone();
        let ctx = Context::new(&original, &FillOptions::default()).unwrap();
        assert!(
            ctx.finish(&original, &mut output, &FillOptions::default())
                .unwrap()
                .is_empty()
        );
        assert_eq!(original.parts, output.parts);
    }
    #[test]
    fn avoids_existing_and_dangling_declaration_names_and_preserves_wrong_default() {
        let mut original = package();
        original.parts.insert("[Content_Types].xml".into(),format!("<Types xmlns='{}'><Default Extension='png' ContentType='application/x-original'/><Override PartName='/word/media/lomcp-image-1.png' ContentType='image/old'/></Types>",xml::CT).into_bytes());
        original.parts.insert("word/_rels/document.xml.rels".into(),format!("<Relationships xmlns='{}'><Relationship Id='rId1' Type='{}' Target='media/lomcp-image-2.png'/></Relationships>",xml::REL,IMAGE_REL).into_bytes());
        let mut ctx = Context::new(&original, &FillOptions::default()).unwrap();
        let binding = ctx.bind("word/document.xml", &value(), frame()).unwrap();
        assert_eq!(binding.audit.media_part, "word/media/lomcp-image-3.png");
        let mut out = original.clone();
        ctx.finish(&original, &mut out, &FillOptions::default())
            .unwrap();
        let ct = std::str::from_utf8(&out.parts["[Content_Types].xml"]).unwrap();
        assert!(ct.contains("<Default Extension='png' ContentType='application/x-original'/>"));
        assert!(
            ct.contains("PartName=\"/word/media/lomcp-image-3.png\" ContentType=\"image/png\"")
        );
    }
    #[test]
    fn clones_and_new_images_share_the_same_fresh_id_domain() {
        let original = package();
        let options = FillOptions::default();
        let mut ctx = Context::new(&original, &options).unwrap();
        let binding = ctx.bind("word/document.xml", &value(), frame()).unwrap();
        let fragment = format!(
            "<scope xmlns:wp='http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing'><wp:docPr id='{}' name='new'/><wp:docPr id='1' name='old'/></scope>",
            binding.doc_pr
        );
        let (xml, _, ids) = ctx
            .ids
            .rewrite("word/document.xml", &fragment, &options.limits)
            .unwrap();
        assert_eq!(ids, 1);
        let text = std::str::from_utf8(&xml).unwrap();
        assert!(text.contains(&format!("id='{}'", binding.doc_pr)));
        assert!(!text.contains("id='1'"));
    }
    #[test]
    fn duplicate_declarations_and_package_capacity_fail_closed() {
        let mut original = package();
        original.parts.insert("word/_rels/document.xml.rels".into(),format!("<Relationships xmlns='{}'><Relationship Id='rId1'/><Relationship Id='rId1'/></Relationships>",xml::REL).into_bytes());
        let mut ctx = Context::new(&original, &FillOptions::default()).unwrap();
        assert!(ctx.bind("word/document.xml", &value(), frame()).is_err());
        let original = package();
        let mut options = FillOptions::default();
        options.limits.max_parts = original.parts.len();
        let mut ctx = Context::new(&original, &options).unwrap();
        ctx.bind("word/document.xml", &value(), frame()).unwrap();
        let mut output = original.clone();
        assert!(ctx.finish(&original, &mut output, &options).is_err());
    }
}
