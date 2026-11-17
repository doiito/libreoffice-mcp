//! Direct formatting of inserted text, with bounded inherited Run contexts.
use crate::{Error, Limits, inject, model::reject, patch, sha256, xml};
use roxmltree::Node;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InlineFormat {
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub half_points: Option<u16>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}
impl InlineFormat {
    pub fn validate(&self) -> Result<(), Error> {
        if self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.strike.is_none()
            && self.half_points.is_none()
            && self.font.is_none()
            && self.color.is_none()
            && self.language.is_none()
        {
            return Err(Error::Value(
                "format patch must contain at least one property".into(),
            ));
        }
        if self.half_points.is_some_and(|n| !(2..=400).contains(&n)) {
            return Err(Error::Value("font size outside 1..200 points".into()));
        }
        if let Some(font) = &self.font {
            if font.is_empty() || font.len() > 128 || font.chars().any(char::is_control) {
                return Err(Error::Value("invalid font name".into()));
            }
            xml::validate_value(font)?;
        }
        if self
            .color
            .as_ref()
            .is_some_and(|c| c.len() != 6 || !c.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(Error::Value(
                "color must have six hexadecimal digits".into(),
            ));
        }
        if self.language.as_ref().is_some_and(|v| {
            v.is_empty()
                || v.len() > 32
                || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            return Err(Error::Value("invalid language tag".into()));
        }
        Ok(())
    }
    fn properties(&self) -> BTreeMap<&'static str, Vec<(&'static str, String)>> {
        let mut out = BTreeMap::new();
        let mut val = |name, value| {
            out.insert(name, vec![("val", value)]);
        };
        for (value, names) in [(self.bold, ["b", "bCs"]), (self.italic, ["i", "iCs"])] {
            if let Some(value) = value {
                for name in names {
                    val(name, if value { "1" } else { "0" }.into());
                }
            }
        }
        if let Some(value) = self.underline {
            val("u", if value { "single" } else { "none" }.into());
        }
        if let Some(value) = self.strike {
            val("strike", if value { "1" } else { "0" }.into());
            val("dstrike", "0".into());
        }
        if let Some(value) = self.half_points {
            val("sz", value.to_string());
            val("szCs", value.to_string());
        }
        if let Some(value) = &self.color {
            val("color", value.to_ascii_uppercase());
        }
        if let Some(value) = &self.font {
            out.insert(
                "rFonts",
                ["ascii", "hAnsi", "eastAsia", "cs"]
                    .into_iter()
                    .map(|a| (a, value.clone()))
                    .collect(),
            );
        }
        if let Some(value) = &self.language {
            out.insert(
                "lang",
                ["val", "eastAsia", "bidi"]
                    .into_iter()
                    .map(|a| (a, value.clone()))
                    .collect(),
            );
        }
        out
    }
}

#[derive(Debug)]
pub(crate) struct Splice {
    pub before: String,
    pub after: String,
    pub properties_sha256: String,
}
impl Splice {
    pub(crate) fn bytes(&self) -> usize {
        self.before.len().saturating_add(self.after.len())
    }
    pub(crate) fn content(&self, text: &str) -> String {
        format!("{}{}{}", self.before, inject::new_text(text), self.after)
    }
}

fn new_property(name: &str, attrs: &[(&str, String)]) -> String {
    let mut out = format!("<lomcpe:{name} xmlns:lomcpe=\"{}\"", xml::W);
    for (name, value) in attrs {
        out.push_str(&format!(" lomcpe:{name}=\"{}\"", xml::escape(value)));
    }
    out.push_str("/>");
    out
}

fn property(node: Node<'_, '_>, source: &str, attrs: &[(&str, String)]) -> Result<String, Error> {
    if node
        .children()
        .any(|n| n.is_element() || n.text().is_some_and(|v| !v.trim().is_empty()))
    {
        return Err(reject(
            "EDIT_UNSUPPORTED",
            "complex direct formatting property",
        ));
    }
    let remove: &[&str] = match node.tag_name().name() {
        "rFonts" => &["asciiTheme", "hAnsiTheme", "eastAsiaTheme", "cstheme"],
        "color" => &["themeColor", "themeTint", "themeShade"],
        _ => &[],
    };
    let mut edits = Vec::new();
    for a in node
        .attributes()
        .filter(|a| a.namespace() == Some(xml::W) && remove.contains(&a.name()))
    {
        edits.push((a.range(), String::new()));
    }
    let mut prefix = node
        .namespaces()
        .find(|n| n.uri() == xml::W && n.name().is_some())
        .map(|n| n.name().unwrap_or("").to_owned());
    let mut additions = String::new();
    for (name, value) in attrs {
        if let Some(a) = node.attribute_node((xml::W, *name)) {
            edits.push((a.range_value(), xml::escape(value)));
        } else {
            if prefix.is_none() {
                let mut i = 0;
                while node
                    .lookup_namespace_uri(Some(&format!("lomcpe{i}")))
                    .is_some()
                {
                    i += 1;
                }
                let p = format!("lomcpe{i}");
                additions.push_str(&format!(" xmlns:{p}=\"{}\"", xml::W));
                prefix = Some(p);
            }
            additions.push_str(&format!(
                " {}:{name}=\"{}\"",
                prefix.as_deref().unwrap_or(""),
                xml::escape(value)
            ));
        }
    }
    let open_end = patch::opening_end(node, source);
    let at = open_end
        - if source[node.range().start..open_end].ends_with("/>") {
            2
        } else {
            1
        };
    edits.push((at..at, additions));
    edits.sort_by_key(|(r, _)| r.start);
    let mut cursor = node.range().start;
    let mut out = String::new();
    for (range, replacement) in edits {
        if range.start < cursor {
            return Err(Error::Invariant("overlapping formatting attributes".into()));
        }
        out.push_str(&source[cursor..range.start]);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&source[cursor..node.range().end]);
    Ok(out)
}

pub(crate) fn splice(
    node: Option<Node<'_, '_>>,
    source: &str,
    format: &InlineFormat,
    replacement: &str,
    budget: &mut usize,
    limits: &Limits,
) -> Result<Arc<Splice>, Error> {
    let run = node
        .map(|n| {
            n.parent()
                .filter(|r| xml::is(*r, xml::W, "r"))
                .ok_or_else(|| reject("EDIT_UNSUPPORTED", "format anchor must be an ordinary run"))
        })
        .transpose()?;
    let mut pr = None;
    if let Some(run) = run {
        if run.attributes().any(|a| {
            a.namespace() != Some(xml::W) || !matches!(a.name(), "rsidR" | "rsidRPr" | "rsidDel")
        }) {
            return Err(reject(
                "EDIT_UNSUPPORTED",
                "run split has unsupported identity or metadata attributes",
            ));
        }
        let properties: Vec<_> = run
            .children()
            .filter(|n| xml::is(*n, xml::W, "rPr"))
            .collect();
        if properties.len() > 1
            || properties
                .first()
                .is_some_and(|p| run.children().find(|n| n.is_element()) != Some(*p))
        {
            return Err(reject("EDIT_UNSUPPORTED", "ambiguous run properties"));
        }
        pr = properties.first().copied();
        if let Some(pr) = pr {
            if pr.descendants().filter(|n| n.is_element()).any(|n| {
                !crate::blocks::ids::supported(n)
                    || (n.tag_name().namespace() == Some(xml::W)
                        && matches!(
                            n.tag_name().name(),
                            "rPrChange"
                                | "ins"
                                | "del"
                                | "moveFrom"
                                | "moveTo"
                                | "p"
                                | "pPr"
                                | "r"
                                | "tbl"
                                | "tr"
                                | "tc"
                                | "sdt"
                                | "sdtContent"
                                | "drawing"
                                | "fldChar"
                                | "fldSimple"
                                | "instrText"
                                | "hyperlink"
                                | "bookmarkStart"
                                | "bookmarkEnd"
                                | "sectPr"
                                | "altChunk"
                                | "object"
                        ))
                    || (xml::is(n, xml::W, "rPr") && n != pr)
            }) {
                return Err(reject(
                    "EDIT_UNSUPPORTED",
                    "format inheritance has revisions or unsupported identities",
                ));
            }
            let mut names = BTreeSet::new();
            if pr
                .children()
                .filter(|n| n.is_element())
                .any(|n| !names.insert((n.tag_name().namespace(), n.tag_name().name())))
            {
                return Err(reject(
                    "EDIT_UNSUPPORTED",
                    "duplicate direct formatting properties",
                ));
            }
        }
    }
    let desired = format.properties();
    let additions: Vec<_> = desired
        .iter()
        .map(|(name, attrs)| new_property(name, attrs))
        .collect();
    // Word 2010 textFill supersedes the ordinary color element. Keep the
    // existing extension/MCE boundary and replace only its new Run's paint.
    let direct_fill = pr.and_then(|p|p.children().find(|n|xml::is(*n,xml::W14,"textFill")))
        .zip(format.color.as_deref()).map(|(node,color)| (node,format!(
            "<lomcpe14:textFill xmlns:lomcpe14=\"{}\"><lomcpe14:solidFill><lomcpe14:srgbClr lomcpe14:val=\"{}\"/></lomcpe14:solidFill></lomcpe14:textFill>",
            xml::W14, color.to_ascii_uppercase()
        )));
    let raw_pr = pr.map(|p| &source[p.range()]).unwrap_or("");
    let open = run
        .map(|r| &source[r.range().start..patch::opening_end(r, source)])
        .unwrap_or("");
    let binding_bound = run
        .map(|r| {
            r.namespaces()
                .map(|n| n.uri().len().saturating_mul(6) + n.name().map_or(0, str::len) + 16)
                .sum::<usize>()
        })
        .unwrap_or(128);
    // Count before copying a possibly very large inherited rPr or namespace set.
    let estimate = raw_pr
        .len()
        .saturating_mul(2)
        .saturating_add(open.len())
        .saturating_add(binding_bound)
        .saturating_add(additions.iter().map(String::len).sum::<usize>())
        .saturating_add(direct_fill.as_ref().map_or(0, |(_, xml)| xml.len()))
        .saturating_add(replacement.len().saturating_mul(6))
        .saturating_add(512);
    *budget = budget.saturating_add(estimate);
    if *budget > limits.max_part_bytes {
        return Err(reject(
            "OUTPUT_SIZE",
            "formatted run contexts exceed expansion budget",
        ));
    }
    let properties = if let Some(pr) = pr {
        let mut patches = Vec::new();
        if let Some((node, xml)) = direct_fill {
            patches.push((node.range(), xml));
        }
        let mut missing = String::new();
        for (name, attrs) in &desired {
            if let Some(n) = pr.children().find(|n| xml::is(*n, xml::W, name)) {
                patches.push((n.range(), property(n, source, attrs)?));
            } else {
                missing.push_str(&new_property(name, attrs));
            }
        }
        if raw_pr.ends_with("/>") {
            patch::inner(pr, source, missing, crate::ChangeKind::Text).replacement
        } else {
            let at = pr.range().start + raw_pr.rfind("</").expect("parsed close");
            patches.push((at..at, missing));
            patches.sort_by_key(|(r, _)| r.start);
            let mut cursor = pr.range().start;
            let mut out = String::new();
            for (range, replacement) in patches {
                out.push_str(&source[cursor..range.start]);
                out.push_str(&replacement);
                cursor = range.end;
            }
            out.push_str(&source[cursor..pr.range().end]);
            out
        }
    } else {
        format!(
            "<lomcpe:rPr xmlns:lomcpe=\"{}\">{}</lomcpe:rPr>",
            xml::W,
            additions.concat()
        )
    };
    let name = run.map(|r| patch::qname(r, source)).unwrap_or("lomcpe:r");
    let bindings = run
        .map(patch::bindings)
        .unwrap_or_else(|| format!(" xmlns:lomcpe=\"{}\"", xml::W));
    let close = if run.is_some() {
        format!("</{name}>")
    } else {
        String::new()
    };
    Ok(Arc::new(Splice {
        before: format!("{close}<{name}{bindings}>{properties}"),
        after: format!("</{name}>{open}{raw_pr}"),
        properties_sha256: sha256(properties.as_bytes()),
    }))
}
