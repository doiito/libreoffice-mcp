//! Append-only OPC declarations. Original child nodes remain byte-identical.
use crate::{
    ChangeKind, Error, Limits,
    patch::{self, Patch},
    xml,
};

pub(super) enum Kind {
    Relationships,
    ContentTypes,
}
impl Kind {
    fn names(&self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Self::Relationships => (xml::REL, "Relationships", &["Relationship"]),
            Self::ContentTypes => (xml::CT, "Types", &["Default", "Override"]),
        }
    }
}
pub(super) fn nodes(
    part: &str,
    source: &[u8],
    kind: Kind,
    added: &str,
    limits: &Limits,
) -> Result<Vec<u8>, Error> {
    let (namespace, root_name, entries) = kind.names();
    let original = xml::parse(part, source, limits)?;
    let root = original.root_element();
    if !xml::is(root, namespace, root_name)
        || root.children().any(|n| {
            n.is_element() && !entries.iter().any(|name| xml::is(n, namespace, name))
                || n.is_text() && n.text().is_some_and(|s| !s.trim().is_empty())
        })
    {
        return Err(crate::model::reject(
            "IMAGE_PACKAGE",
            "invalid declaration root or child",
        ));
    }
    let text = std::str::from_utf8(source)
        .map_err(|_| Error::Invariant("validated declaration encoding".into()))?;
    let opening = patch::opening_end(root, text);
    let patch = if text[root.range().start..opening].ends_with("/>") {
        let prefix = &text[root.range().start..opening - 2];
        Patch::new(
            root.range(),
            format!("{prefix}>{added}</{}>", patch::qname(root, text)),
            ChangeKind::ImagePackageAppend,
        )
    } else {
        let close = text[root.range()]
            .rfind("</")
            .ok_or_else(|| Error::Invariant("declaration closing root".into()))?
            + root.range().start;
        Patch::new(close..close, added, ChangeKind::ImagePackageAppend)
    };
    let (output, _) = patch::apply(part, text, vec![patch], limits)?;
    let after = xml::parse(part, &output, limits)?;
    let entries = |doc: &roxmltree::Document<'_>, bytes: &[u8]| {
        doc.root_element()
            .children()
            .filter(|n| n.is_element())
            .map(|n| bytes[n.range()].to_vec())
            .collect::<Vec<_>>()
    };
    let before_entries = entries(&original, source);
    let after_entries = entries(&after, &output);
    if !after_entries.starts_with(&before_entries) {
        return Err(Error::Invariant(
            "image declaration append changed an original entry".into(),
        ));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn namespaced_roots_comments_and_original_entry_spelling_remain_exact() {
        let source = format!(
            "<?xml version='1.0'?><p:Relationships xmlns:p='{}'><!--keep--><p:Relationship Id='rId1' Target='media/a.png' Type='old'/></p:Relationships>",
            xml::REL
        );
        let added = format!(
            "<lomcpr:Relationship xmlns:lomcpr='{}' Id='rId2' Target='media/b.png' Type='new'/>",
            xml::REL
        );
        let result = nodes(
            "word/_rels/document.xml.rels",
            source.as_bytes(),
            Kind::Relationships,
            &added,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(result).unwrap(),
            source.replace("</p:Relationships>", &(added + "</p:Relationships>"))
        );
    }
    #[test]
    fn empty_self_closing_root_only_expands_its_container() {
        let source = format!("<Relationships xmlns='{}' />", xml::REL);
        let added = format!(
            "<r:Relationship xmlns:r='{}' Id='rId1' Target='media/a.png' Type='image'/>",
            xml::REL
        );
        let result = nodes(
            "rels",
            source.as_bytes(),
            Kind::Relationships,
            &added,
            &Limits::default(),
        )
        .unwrap();
        let text = std::str::from_utf8(&result).unwrap();
        assert!(text.starts_with(&format!("<Relationships xmlns='{}' >", xml::REL)));
        assert!(text.contains(&added));
        assert!(
            nodes(
                "rels",
                b"<wrong/>",
                Kind::Relationships,
                &added,
                &Limits::default()
            )
            .is_err()
        );
    }
}

/// Resolve an internal OPC target with no host path or network interpretation.
/// The caller separately checks relationship type, external mode and existence.
pub(crate) fn resolve(source_part: &str, target: &str) -> Result<String, Error> {
    let mut decoded = Vec::with_capacity(target.len());
    let bytes = target.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let pair = bytes.get(i + 1..i + 3).ok_or_else(|| {
                crate::model::reject("IMAGE_PACKAGE", "truncated relationship URI escape")
            })?;
            let text = std::str::from_utf8(pair).map_err(|_| {
                crate::model::reject("IMAGE_PACKAGE", "invalid relationship URI escape")
            })?;
            decoded.push(u8::from_str_radix(text, 16).map_err(|_| {
                crate::model::reject("IMAGE_PACKAGE", "invalid relationship URI escape")
            })?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let target = std::str::from_utf8(&decoded)
        .map_err(|_| crate::model::reject("IMAGE_PACKAGE", "relationship URI is not UTF-8"))?;
    if target.is_empty()
        || target.starts_with("//")
        || target.contains(['\\', ':', '?', '#'])
        || target.chars().any(char::is_control)
    {
        return Err(crate::model::reject(
            "IMAGE_PACKAGE",
            "unsupported internal image URI",
        ));
    }
    let mut parts = if target.starts_with('/') {
        Vec::new()
    } else {
        source_part
            .rsplit_once('/')
            .map(|(p, _)| p.split('/').collect())
            .unwrap_or_default()
    };
    for segment in target.split('/') {
        match segment {
            "" | "." => (),
            ".." => {
                if parts.pop().is_none() {
                    return Err(crate::model::reject(
                        "IMAGE_PACKAGE",
                        "relationship URI escapes package",
                    ));
                }
            }
            _ => parts.push(segment),
        }
    }
    if parts.is_empty() {
        return Err(crate::model::reject(
            "IMAGE_PACKAGE",
            "empty relationship target",
        ));
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod uri_tests {
    use super::*;
    #[test]
    fn resolves_internal_package_uris_without_host_or_remote_access() {
        for (source, target, expected) in [
            ("word/document.xml", "media/a%20b.png", "word/media/a b.png"),
            ("word/header1.xml", "/word/media/a.png", "word/media/a.png"),
            (
                "word/headers/h.xml",
                "../media/中文.png",
                "word/media/中文.png",
            ),
        ] {
            assert_eq!(resolve(source, target).unwrap(), expected);
        }
        for target in [
            "../../outside.png",
            "http://host/a.png",
            "//host/a.png?x",
            "media/a.png#fragment",
            "media/%GG.png",
            "media/a\\b.png",
            "media/%00.png",
        ] {
            assert!(resolve("word/document.xml", target).is_err(), "{target}");
        }
    }
}
