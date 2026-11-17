//! Package-aware validation of analyzed picture controls. Never follows a URL.
use super::{
    append,
    context::{IMAGE_REL, relationship_part},
};
use crate::{Defect, DefectKind, Error, FillOptions, Package, TagOccurrence, scan, xml};
use std::collections::BTreeMap;

pub(crate) fn targets(
    package: &Package,
    tags: &[TagOccurrence],
    options: &FillOptions,
) -> Result<Vec<Defect>, Error> {
    let mut groups = BTreeMap::<&str, Vec<&TagOccurrence>>::new();
    for t in tags {
        if t.sdt.as_ref().and_then(|s| s.picture.as_ref()).is_some() {
            groups.entry(&t.part).or_default().push(t);
        }
    }
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let mut types = BTreeMap::new();
    let mut overrides = BTreeMap::new();
    let mut types_valid = true;
    if let Some(bytes) = package.part("[Content_Types].xml") {
        let doc = xml::parse("[Content_Types].xml", bytes, &options.limits)?;
        let root = doc.root_element();
        types_valid &= xml::is(root, xml::CT, "Types");
        for n in root.children().filter(|n| n.is_element()) {
            let content = n.attribute("ContentType").unwrap_or("");
            types_valid &= !content.is_empty();
            if xml::is(n, xml::CT, "Default") {
                let extension = n.attribute("Extension").unwrap_or("").to_ascii_lowercase();
                types_valid &=
                    !extension.is_empty() && types.insert(extension, content.to_owned()).is_none();
            } else if xml::is(n, xml::CT, "Override") {
                if let Some(name) = n
                    .attribute("PartName")
                    .and_then(|p| append::resolve("", p).ok())
                {
                    types_valid &= overrides
                        .insert(name.to_ascii_lowercase(), content.to_owned())
                        .is_none();
                } else {
                    types_valid = false;
                }
            } else {
                types_valid = false;
            }
        }
    } else {
        types_valid = false;
    }
    let mut part_names = BTreeMap::<String, Vec<&str>>::new();
    for name in package.names() {
        part_names
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push(name);
    }
    let mut defects = Vec::new();
    for (part, tags) in groups {
        let rel_name = relationship_part(part)?;
        let mut rels = BTreeMap::new();
        let mut valid = types_valid;
        if let Some(bytes) = package.part(&rel_name) {
            let doc = xml::parse(&rel_name, bytes, &options.limits)?;
            let root = doc.root_element();
            valid &= xml::is(root, xml::REL, "Relationships");
            for n in root.children().filter(|n| n.is_element()) {
                let id = n.attribute("Id").unwrap_or("");
                let kind = n.attribute("Type").unwrap_or("");
                let target = n.attribute("Target").unwrap_or("");
                let mode = n.attribute("TargetMode");
                valid &= xml::is(n, xml::REL, "Relationship")
                    && !id.is_empty()
                    && rels
                        .insert(
                            id.to_owned(),
                            (kind.to_owned(), target.to_owned(), mode.map(str::to_owned)),
                        )
                        .is_none();
            }
        } else {
            valid = false;
        }
        for tag in tags {
            let Some(picture) = tag.sdt.as_ref().and_then(|s| s.picture.as_ref()) else {
                continue;
            };
            let safe = valid
                && rels
                    .get(&picture.relationship_id)
                    .is_some_and(|(kind, target, mode)| {
                        if kind != IMAGE_REL || mode.as_ref().is_some_and(|s| s != "Internal") {
                            return false;
                        }
                        let Ok(target) = append::resolve(part, target) else {
                            return false;
                        };
                        let Some(names) = part_names.get(&target.to_ascii_lowercase()) else {
                            return false;
                        };
                        if names.len() != 1 {
                            return false;
                        }
                        let mime = overrides.get(&target.to_ascii_lowercase()).or_else(|| {
                            target
                                .rsplit_once('.')
                                .and_then(|(_, ext)| types.get(&ext.to_ascii_lowercase()))
                        });
                        mime.is_some_and(|m| m.starts_with("image/"))
                    });
            if !safe {
                defects.push(scan::defect(part,tag.paragraph_index,DefectKind::UnsupportedSdt,Some(tag.name.clone()),"picture requires unambiguous internal image relationship, existing media and content type"));
            }
        }
    }
    Ok(defects)
}

/// Inspect the actual reopened output package, not just the asset journal.
/// Counts ensure each reported occurrence remains in the correct story and no
/// asset was registered while its drawing disappeared during block expansion.
pub(crate) fn output(
    package: &Package,
    tags: &[crate::TagFill],
    options: &FillOptions,
) -> Result<(), Error> {
    use crate::model::reject;
    let mut expected = BTreeMap::<&str, BTreeMap<&str, (&str, &str, usize)>>::new();
    for tag in tags {
        if let Some(image) = &tag.image {
            let binding = expected
                .entry(&tag.part)
                .or_default()
                .entry(&image.relationship_id)
                .or_insert((&image.media_part, &image.normalized_sha256, 0));
            if binding.0 != image.media_part || binding.1 != image.normalized_sha256 {
                return Err(reject(
                    "IMAGE_PACKAGE",
                    "conflicting image output audit binding",
                ));
            }
            binding.2 += 1;
        }
    }
    if expected.is_empty() {
        return Ok(());
    }
    let ct = package
        .part("[Content_Types].xml")
        .ok_or_else(|| reject("IMAGE_PACKAGE", "output content types missing"))?;
    let doc = xml::parse("[Content_Types].xml", ct, &options.limits)?;
    if !xml::is(doc.root_element(), xml::CT, "Types") {
        return Err(reject(
            "IMAGE_PACKAGE",
            "output content types root is invalid",
        ));
    }
    let mut defaults = BTreeMap::new();
    let mut overrides = BTreeMap::new();
    for n in doc.root_element().children().filter(|n| n.is_element()) {
        let mime = n.attribute("ContentType").unwrap_or("");
        if xml::is(n, xml::CT, "Default") {
            if defaults
                .insert(
                    n.attribute("Extension").unwrap_or("").to_ascii_lowercase(),
                    mime,
                )
                .is_some()
            {
                return Err(reject("IMAGE_PACKAGE", "output has ambiguous defaults"));
            }
        } else if xml::is(n, xml::CT, "Override") {
            let name = append::resolve("", n.attribute("PartName").unwrap_or(""))?;
            if overrides.insert(name.to_ascii_lowercase(), mime).is_some() {
                return Err(reject("IMAGE_PACKAGE", "output has ambiguous overrides"));
            }
        } else {
            return Err(reject(
                "IMAGE_PACKAGE",
                "output content type declaration is unsupported",
            ));
        }
    }
    let mime = |part: &str| {
        overrides
            .get(&part.to_ascii_lowercase())
            .copied()
            .or_else(|| {
                part.rsplit_once('.').and_then(|(_, extension)| {
                    defaults.get(&extension.to_ascii_lowercase()).copied()
                })
            })
    };
    for (part, bindings) in expected {
        let name = relationship_part(part)?;
        if mime(&name) != Some("application/vnd.openxmlformats-package.relationships+xml") {
            return Err(reject(
                "IMAGE_PACKAGE",
                "image output relationship part has wrong content type",
            ));
        }
        let bytes = package
            .part(&name)
            .ok_or_else(|| reject("IMAGE_PACKAGE", "image output relationship part missing"))?;
        let doc = xml::parse(&name, bytes, &options.limits)?;
        let mut found = BTreeMap::new();
        if !xml::is(doc.root_element(), xml::REL, "Relationships") {
            return Err(reject(
                "IMAGE_PACKAGE",
                "output image relationships root is invalid",
            ));
        }
        for n in doc.root_element().children().filter(|n| n.is_element()) {
            let id = n.attribute("Id").unwrap_or("");
            if found.insert(id, n).is_some() {
                return Err(reject(
                    "IMAGE_PACKAGE",
                    "image output has duplicate relationship IDs",
                ));
            }
        }
        for (id, (media, hash, _)) in &bindings {
            let n = found
                .get(id)
                .ok_or_else(|| reject("IMAGE_PACKAGE", "image output binding is missing"))?;
            if !xml::is(*n, xml::REL, "Relationship")
                || n.attribute("Type") != Some(IMAGE_REL)
                || n.attribute("TargetMode").is_some_and(|s| s != "Internal")
                || append::resolve(part, n.attribute("Target").unwrap_or(""))? != *media
                || mime(media) != Some("image/png")
                || package
                    .part(media)
                    .is_none_or(|bytes| crate::sha256(bytes) != *hash)
            {
                return Err(reject(
                    "IMAGE_PACKAGE",
                    "image output bytes, relationship or MIME binding differ",
                ));
            }
        }
        let bytes = package
            .part(part)
            .ok_or_else(|| reject("IMAGE_PACKAGE", "image output story missing"))?;
        let doc = xml::parse(part, bytes, &options.limits)?;
        let mut counts = BTreeMap::<&str, usize>::new();
        for node in doc
            .descendants()
            .filter(|n| xml::is(*n, super::geometry::A, "blip"))
        {
            if let Some(id) = node.attribute((super::geometry::R, "embed"))
                && bindings.contains_key(id)
            {
                *counts.entry(id).or_default() += 1;
            }
        }
        if bindings
            .iter()
            .any(|(id, (_, _, count))| counts.get(id).copied().unwrap_or(0) != *count)
        {
            return Err(reject(
                "IMAGE_PACKAGE",
                "image output occurrence count differs from audit",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod output_tests {
    use super::*;
    use crate::{
        TemplateValue, document_create,
        images::{ImageFit, ImageValue},
    };
    use image::{ExtendedColorType, ImageEncoder};
    #[test]
    fn reopened_output_guard_rejects_wrong_bytes_targets_mime_and_missing_occurrences() {
        let specification = document_create::NewDocument::default();
        let mut wire = serde_json::to_value(specification).unwrap();
        wire["body"] = serde_json::json!([{"kind":"paragraph","runs":[{"text":"{{photo}}"}]}]);
        let specification = serde_json::from_value(wire).unwrap();
        let options = FillOptions::default();
        let created = document_create::create(&specification, &options.limits).unwrap();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[1, 2, 3, 255], 1, 1, ExtendedColorType::Rgba8)
            .unwrap();
        let value = ImageValue::from_bytes(
            png,
            "owned".into(),
            Some((914400, 914400)),
            ImageFit::Contain,
        )
        .unwrap();
        let result = crate::fill_template_values(
            &created.bytes,
            &BTreeMap::from([("photo".into(), TemplateValue::Image(value))]),
            &options,
        )
        .unwrap();
        let package = Package::read(result.bytes.as_ref().unwrap(), &options.limits).unwrap();
        let tags = &result.report.filled;
        let audit = tags[0].image.as_ref().unwrap();
        assert!(output(&package, tags, &options).is_ok());
        for mutation in ["bytes", "target", "mime", "occurrence"] {
            let mut bad = package.clone();
            match mutation {
                "bytes" => {
                    bad.parts.get_mut(&audit.media_part).unwrap()[0] ^= 1;
                }
                "target" => {
                    let source = String::from_utf8(bad.parts[&audit.relationship_part].clone())
                        .unwrap()
                        .replace(
                            audit.media_part.strip_prefix("word/").unwrap(),
                            "media/missing.png",
                        );
                    bad.parts
                        .insert(audit.relationship_part.clone(), source.into_bytes());
                }
                "mime" => {
                    let source = String::from_utf8(bad.parts["[Content_Types].xml"].clone())
                        .unwrap()
                        .replace("image/png", "image/jpeg");
                    bad.parts
                        .insert("[Content_Types].xml".into(), source.into_bytes());
                }
                _ => {
                    let source = String::from_utf8(bad.parts[&tags[0].part].clone())
                        .unwrap()
                        .replace(
                            &format!("r:embed=\"{}\"", audit.relationship_id),
                            "r:embed=\"missing\"",
                        );
                    bad.parts.insert(tags[0].part.clone(), source.into_bytes());
                }
            }
            assert!(output(&bad, tags, &options).is_err(), "{mutation}");
        }
    }
}
