use crate::{Error, Limits, model::reject};
use roxmltree::{Document, Node, ParsingOptions};

pub(crate) const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(crate) const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
pub(crate) const STRICT_W: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
pub(crate) const M: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
pub(crate) const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
pub(crate) const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

pub(crate) fn parse<'a>(
    part: &str,
    bytes: &'a [u8],
    limits: &Limits,
) -> Result<Document<'a>, Error> {
    let text = std::str::from_utf8(bytes).map_err(|e| Error::Xml {
        part: part.into(),
        message: e.to_string(),
    })?;
    // DTDs, including unused ones, are outside the accepted package contract.
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err(reject("XML_DTD", format!("DTD/entity in {part}")));
    }
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: limits.max_xml_nodes,
            ..ParsingOptions::default()
        },
    )
    .map_err(|e| Error::Xml {
        part: part.into(),
        message: e.to_string(),
    })?;
    // Check encoding declarations rather than interpreting UTF-16 as UTF-8.
    if text.trim_start_matches('\u{feff}').starts_with("<?xml") {
        let decl = text.split("?>").next().unwrap_or("").to_ascii_lowercase();
        if let Some((_, encoding)) = decl.split_once("encoding") {
            let encoding = encoding.trim_start().strip_prefix('=').unwrap_or("").trim();
            if !["\"utf-8\"", "'utf-8'", "\"us-ascii\"", "'us-ascii'"]
                .iter()
                .any(|v| encoding.starts_with(v))
            {
                return Err(reject(
                    "XML_ENCODING",
                    format!("unsupported encoding in {part}"),
                ));
            }
        }
    }
    if doc.descendants().any(|n| {
        n.ancestors()
            .take(limits.max_xml_depth.saturating_add(2))
            .count()
            > limits.max_xml_depth.saturating_add(1)
    }) {
        return Err(reject("XML_DEPTH", format!("XML depth exceeded in {part}")));
    }
    Ok(doc)
}

pub(crate) fn is(node: Node<'_, '_>, ns: &str, local: &str) -> bool {
    node.is_element() && node.tag_name().namespace() == Some(ns) && node.tag_name().name() == local
}

pub(crate) fn validate_value(value: &str) -> Result<(), Error> {
    if value.chars().all(|c| matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')) {
        Ok(())
    } else {
        Err(Error::Value("XML 1.0 forbids a supplied control character".into()))
    }
}

pub(crate) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Find a start-tag end without being confused by a quoted '>' attribute value.
pub(crate) fn opening_end(source: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in source.char_indices() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i + 1),
            _ => (),
        }
    }
    None
}
