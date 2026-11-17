use crate::{Error, Warning, model::reject, xml};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read, Write},
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_zip_bytes: usize,
    pub max_total_bytes: usize,
    pub max_part_bytes: usize,
    pub max_parts: usize,
    pub max_compression_ratio: u64,
    pub max_xml_depth: usize,
    pub max_xml_nodes: u32,
    pub max_tag_occurrences: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_zip_bytes: 50 * 1024 * 1024,
            max_total_bytes: 400 * 1024 * 1024,
            max_part_bytes: 64 * 1024 * 1024,
            max_parts: 2048,
            max_compression_ratio: 100,
            max_xml_depth: 256,
            max_xml_nodes: 1_000_000,
            max_tag_occurrences: 10_000,
        }
    }
}

impl Limits {
    fn validate(&self) -> Result<(), Error> {
        if self.max_zip_bytes == 0
            || self.max_total_bytes == 0
            || self.max_part_bytes == 0
            || self.max_parts == 0
            || self.max_compression_ratio == 0
            || self.max_xml_depth == 0
            || self.max_xml_nodes == 0
            || self.max_tag_occurrences == 0
        {
            return Err(Error::Config("all package limits must be positive".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartClass {
    Readonly,
    Core,
    Conditional,
}

pub fn classify_part(name: &str) -> PartClass {
    if name.strip_prefix("word/").is_some_and(core_story) {
        return PartClass::Core;
    }
    if name == "[Content_Types].xml"
        || name
            .strip_prefix("word/_rels/")
            .and_then(|n| n.strip_suffix(".rels"))
            .is_some_and(core_story)
    {
        PartClass::Conditional
    } else {
        PartClass::Readonly
    }
}
fn core_story(name: &str) -> bool {
    if matches!(
        name,
        "document.xml" | "footnotes.xml" | "endnotes.xml" | "comments.xml"
    ) {
        return true;
    }
    ["header", "footer"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .and_then(|n| n.strip_suffix(".xml"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
    })
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug, Clone)]
pub struct Package {
    pub(crate) parts: BTreeMap<String, Vec<u8>>,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) input_sha256: String,
}

const DOCX_MAIN_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const RELATIONSHIPS_TYPE: &str = "application/vnd.openxmlformats-package.relationships+xml";
const OFFICE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const STRICT_OFFICE_REL: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";
const OFFICE_ATTRIBUTE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT_OFFICE_ATTRIBUTE_REL: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

struct Relationship {
    relation_type: String,
    target: String,
    external: bool,
}

struct ContentTypes {
    defaults: BTreeMap<String, String>,
    overrides: BTreeMap<String, String>,
}

fn declaration_map(document: &roxmltree::Document<'_>) -> Result<ContentTypes, Error> {
    let root = document.root_element();
    if !xml::is(root, xml::CT, "Types") {
        return Err(reject("NOT_DOCX", "invalid content types root"));
    }
    if root
        .children()
        .any(|node| node.is_text() && node.text().is_some_and(|text| !text.trim().is_empty()))
    {
        return Err(reject("NOT_DOCX", "invalid content types text"));
    }
    let mut defaults = BTreeMap::new();
    let mut overrides = BTreeMap::new();
    for child in root.children().filter(|node| node.is_element()) {
        let (key, content_type, map) = if xml::is(child, xml::CT, "Default") {
            (
                child.attribute("Extension"),
                child.attribute("ContentType"),
                &mut defaults,
            )
        } else if xml::is(child, xml::CT, "Override") {
            (
                child.attribute("PartName"),
                child.attribute("ContentType"),
                &mut overrides,
            )
        } else {
            return Err(reject("NOT_DOCX", "invalid content type declaration"));
        };
        let (Some(key), Some(content_type)) = (key, content_type) else {
            return Err(reject("NOT_DOCX", "incomplete content type declaration"));
        };
        let key = if xml::is(child, xml::CT, "Default") {
            key.to_ascii_lowercase()
        } else {
            key.to_owned()
        };
        if key.is_empty()
            || content_type.is_empty()
            || !child.children().all(|node| {
                !node.is_element()
                    && (!node.is_text() || node.text().is_none_or(|t| t.trim().is_empty()))
            })
            || map.insert(key, content_type.to_owned()).is_some()
        {
            return Err(reject("NOT_DOCX", "ambiguous content type declaration"));
        }
    }
    Ok(ContentTypes {
        defaults,
        overrides,
    })
}

fn relationships(
    parts: &BTreeMap<String, Vec<u8>>,
    path: &str,
    source_part: &str,
    limits: &Limits,
) -> Result<(BTreeMap<String, Relationship>, bool), Error> {
    let Some(bytes) = parts.get(path) else {
        return Ok((BTreeMap::new(), false));
    };
    let document = xml::parse(path, bytes, limits)?;
    let root = document.root_element();
    if !xml::is(root, xml::REL, "Relationships") {
        return Err(reject("OPC_RELATIONSHIP", "invalid relationships root"));
    }
    if root
        .children()
        .any(|node| node.is_text() && node.text().is_some_and(|text| !text.trim().is_empty()))
    {
        return Err(reject("OPC_RELATIONSHIP", "invalid relationships text"));
    }
    let mut result = BTreeMap::new();
    let mut missing_target = false;
    for node in root.children().filter(|node| node.is_element()) {
        if !xml::is(node, xml::REL, "Relationship")
            || node.children().any(|child| {
                child.is_element()
                    || child.is_text() && child.text().is_some_and(|text| !text.trim().is_empty())
            })
        {
            return Err(reject("OPC_RELATIONSHIP", "invalid relationship entry"));
        }
        let (Some(id), Some(relation_type), Some(target)) = (
            node.attribute("Id"),
            node.attribute("Type"),
            node.attribute("Target"),
        ) else {
            return Err(reject("OPC_RELATIONSHIP", "incomplete relationship entry"));
        };
        if id.is_empty()
            || id.chars().any(char::is_whitespace)
            || relation_type.is_empty()
            || target.is_empty()
        {
            return Err(reject(
                "OPC_RELATIONSHIP",
                "invalid relationship attributes",
            ));
        }
        let external = match node.attribute("TargetMode") {
            None | Some("Internal") => false,
            Some("External") => true,
            Some(_) => {
                return Err(reject(
                    "OPC_RELATIONSHIP",
                    "invalid relationship target mode",
                ));
            }
        };
        if !external {
            let resolved = resolve_part_uri(source_part, target)
                .map_err(|_| reject("OPC_RELATIONSHIP", "invalid internal relationship target"))?;
            missing_target |= !parts.contains_key(&resolved);
        }
        if result
            .insert(
                id.to_owned(),
                Relationship {
                    relation_type: relation_type.to_owned(),
                    target: target.to_owned(),
                    external,
                },
            )
            .is_some()
        {
            return Err(reject("OPC_RELATIONSHIP", "duplicate relationship id"));
        }
    }
    Ok((result, missing_target))
}

impl Package {
    pub fn part(&self, name: &str) -> Option<&[u8]> {
        self.parts.get(name).map(Vec::as_slice)
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.parts.keys().map(String::as_str)
    }

    pub fn read(input: &[u8], limits: &Limits) -> Result<Self, Error> {
        limits.validate()?;
        if input.len() > limits.max_zip_bytes {
            return Err(reject("ZIP_SIZE", "upload limit exceeded"));
        }
        if input.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
            return Err(reject("OLE2_DISGUISED", "CFB/OLE2 is not DOCX"));
        }
        if !input.starts_with(b"PK\x03\x04") {
            return Err(reject("NOT_DOCX", "expected a ZIP DOCX package"));
        }
        let mut archive = ZipArchive::new(Cursor::new(input))?;
        // The ZIP library indexes names and can collapse duplicates before len/by_index.
        if archive.has_duplicate_names() {
            return Err(reject("ZIP_DUPLICATE", "duplicate central-directory names"));
        }
        if archive.len() > limits.max_parts {
            return Err(reject("ZIP_PARTS", "too many ZIP entries"));
        }
        if archive.has_overlapping_entries()? {
            return Err(reject(
                "ZIP_OVERLAP",
                "overlapping ZIP headers or compressed data",
            ));
        }
        let mut parts = BTreeMap::new();
        let mut folded = BTreeSet::new();
        let mut total = 0usize;
        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            let name = file.name()?.into_owned();
            validate_name(&name)?;
            if file.is_symlink() || file.encrypted() {
                return Err(reject(
                    "ZIP_ENTRY",
                    format!("symlink/encrypted part: {name}"),
                ));
            }
            if !folded.insert(name.to_lowercase()) {
                return Err(reject(
                    "ZIP_DUPLICATE",
                    format!("duplicate/case-conflicting part: {name}"),
                ));
            }
            if file.size() > limits.max_part_bytes as u64
                || file.size() > (limits.max_total_bytes.saturating_sub(total)) as u64
            {
                return Err(reject(
                    "ZIP_EXPANDED_SIZE",
                    format!("expanded size exceeded: {name}"),
                ));
            }
            if file.size()
                > file
                    .compressed_size()
                    .saturating_mul(limits.max_compression_ratio)
            {
                return Err(reject(
                    "ZIP_RATIO",
                    format!("compression ratio exceeded: {name}"),
                ));
            }
            let mut bytes = Vec::new();
            let budget = limits
                .max_part_bytes
                .min(limits.max_total_bytes.saturating_sub(total));
            (&mut file)
                .take(budget as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > budget || bytes.len() as u64 != file.size() {
                return Err(reject(
                    "ZIP_EXPANDED_SIZE",
                    format!("actual size mismatch/limit: {name}"),
                ));
            }
            total += bytes.len();
            if file.is_dir() && !bytes.is_empty() {
                return Err(reject("ZIP_ENTRY", "directory with data"));
            }
            parts.insert(name, bytes);
        }
        let mut package = Self {
            parts,
            warnings: Vec::new(),
            input_sha256: sha256(input),
        };
        package.inspect(limits)?;
        Ok(package)
    }

    fn inspect(&mut self, limits: &Limits) -> Result<(), Error> {
        for name in self.parts.keys() {
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("_xmlsignatures/") || lower.contains("/_xmlsignatures/") {
                return Err(reject(
                    "SIGNED_DOCUMENT",
                    "signed documents cannot be filled",
                ));
            }
            if lower.ends_with("vbaproject.bin")
                || lower.contains("/activex/")
                || lower.contains("/embeddings/")
            {
                return Err(reject(
                    "ACTIVE_CONTENT",
                    format!("macro/embedded active content: {name}"),
                ));
            }
        }
        for (name, bytes) in &self.parts {
            let lower = name.to_ascii_lowercase();
            if !(lower.ends_with(".xml") || lower.ends_with(".rels")) {
                continue;
            }
            let doc = xml::parse(name, bytes, limits)?;
            let mut instructions = String::new();
            for node in doc.descendants().filter(|n| n.is_element()) {
                if xml::is(node, xml::W, "instrText") || xml::is(node, xml::STRICT_W, "instrText") {
                    instructions.push_str(node.text().unwrap_or(""));
                }
                if xml::is(node, xml::W, "attachedTemplate")
                    || xml::is(node, xml::W, "documentProtection")
                    || xml::is(node, xml::STRICT_W, "attachedTemplate")
                    || xml::is(node, xml::STRICT_W, "documentProtection")
                {
                    self.warnings.push(Warning {
                        code: "TEMPLATE_OR_PROTECTION".into(),
                        part: name.clone(),
                        message: node.tag_name().name().into(),
                    });
                }
                if xml::is(node, xml::REL, "Relationship")
                    && node
                        .attribute("TargetMode")
                        .is_some_and(|m| m.eq_ignore_ascii_case("external"))
                {
                    self.warnings.push(Warning {
                        code: "EXTERNAL_RELATIONSHIP".into(),
                        part: name.clone(),
                        message: "external relationship preserved without dereferencing".into(),
                    });
                }
                // Detect semantic content types and relationship types even after filename renaming.
                for attr in node.attributes() {
                    if matches!(attr.name(), "ContentType" | "Type") {
                        let value = attr.value().to_ascii_lowercase();
                        if value.contains("digital-signature") {
                            return Err(reject(
                                "SIGNED_DOCUMENT",
                                format!("signature declaration in {name}"),
                            ));
                        }
                        if ["vbaproject", "macroenabled", "activex", "/oleobject"]
                            .iter()
                            .any(|s| value.contains(s))
                        {
                            return Err(reject(
                                "ACTIVE_CONTENT",
                                format!("active content declaration in {name}"),
                            ));
                        }
                    }
                }
            }
            // Whitespace and split runs cannot hide a DDE field command.
            if instructions.split_whitespace().any(|word| {
                word.eq_ignore_ascii_case("DDE") || word.eq_ignore_ascii_case("DDEAUTO")
            }) {
                return Err(reject("DDE_FIELD", format!("DDE field in {name}")));
            }
        }
        let types = self
            .parts
            .get("[Content_Types].xml")
            .ok_or_else(|| reject("OPC_MISSING", "missing content types"))?;
        let types = xml::parse("[Content_Types].xml", types, limits)?;
        let content_types = declaration_map(&types)?;
        if content_types
            .overrides
            .get("/word/document.xml")
            .map(String::as_str)
            != Some(DOCX_MAIN_TYPE)
        {
            return Err(reject(
                "NOT_DOCX",
                "missing DOCX main document content type",
            ));
        }
        for path in ["_rels/.rels", "word/_rels/document.xml.rels"] {
            if self.parts.contains_key(path)
                && content_types
                    .overrides
                    .get(&format!("/{path}"))
                    .or_else(|| content_types.defaults.get("rels"))
                    .map(String::as_str)
                    != Some(RELATIONSHIPS_TYPE)
            {
                return Err(reject("NOT_DOCX", "invalid relationships content type"));
            }
        }
        if !self.parts.contains_key("_rels/.rels") {
            return Err(reject("OPC_MISSING", "missing root relationships"));
        }
        let (root_rels, root_missing_target) =
            relationships(&self.parts, "_rels/.rels", "", limits)?;
        if root_missing_target {
            self.warnings.push(Warning {
                code: "BROKEN_RELATIONSHIP".into(),
                part: "_rels/.rels".into(),
                message: "one or more internal targets are missing".into(),
            });
        }
        if root_rels
            .values()
            .filter(|entry| {
                entry.relation_type == OFFICE_REL || entry.relation_type == STRICT_OFFICE_REL
            })
            .filter(|entry| {
                !entry.external
                    && resolve_part_uri("", &entry.target)
                        .is_ok_and(|target| target == "word/document.xml")
            })
            .count()
            != 1
            || root_rels
                .values()
                .filter(|entry| {
                    entry.relation_type == OFFICE_REL || entry.relation_type == STRICT_OFFICE_REL
                })
                .count()
                != 1
        {
            return Err(reject(
                "NOT_DOCX",
                "missing unique internal main document relationship",
            ));
        }
        let main = self
            .parts
            .get("word/document.xml")
            .ok_or_else(|| reject("OPC_MISSING", "missing word/document.xml"))?;
        let main = xml::parse("word/document.xml", main, limits)?;
        if !xml::is(main.root_element(), xml::W, "document")
            && !xml::is(main.root_element(), xml::STRICT_W, "document")
        {
            return Err(reject(
                "NOT_DOCX",
                "main document root is not WordprocessingML",
            ));
        }
        let (main_rels, main_missing_target) = relationships(
            &self.parts,
            "word/_rels/document.xml.rels",
            "word/document.xml",
            limits,
        )?;
        if main_missing_target {
            self.warnings.push(Warning {
                code: "BROKEN_RELATIONSHIP".into(),
                part: "word/_rels/document.xml.rels".into(),
                message: "one or more internal targets are missing".into(),
            });
        }
        let mut unbound = false;
        for node in main.descendants().filter(|node| node.is_element()) {
            for attribute in node.attributes() {
                if matches!(
                    attribute.namespace(),
                    Some(OFFICE_ATTRIBUTE_REL | STRICT_OFFICE_ATTRIBUTE_REL)
                ) && matches!(attribute.name(), "id" | "embed" | "link")
                    && !main_rels.contains_key(attribute.value())
                {
                    unbound = true;
                }
            }
        }
        if unbound {
            self.warnings.push(Warning {
                code: "BROKEN_RELATIONSHIP".into(),
                part: "word/document.xml".into(),
                message: "one or more relationship references are unbound".into(),
            });
        }
        Ok(())
    }

    pub(crate) fn write(&self) -> Result<Vec<u8>, Error> {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        // Stored parts keep output compression ratios within the same safety policy,
        // including long repetitive user values. Compression is a later size optimization.
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o600);
        for (name, bytes) in &self.parts {
            if name.ends_with('/') {
                archive.add_directory(name, options)?;
            } else {
                archive.start_file(name, options)?;
                archive.write_all(bytes)?;
            }
        }
        Ok(archive.finish()?.into_inner())
    }
}

fn validate_name(name: &str) -> Result<(), Error> {
    let path = name.strip_suffix('/').unwrap_or(name);
    if path.is_empty()
        || name.len() > 1024
        || name.starts_with('/')
        || name.contains(['\\', '\0', ':', '%'])
        || path
            .split('/')
            .any(|s| s.is_empty() || matches!(s, "." | ".."))
    {
        return Err(reject("ZIP_PATH", format!("unsafe part name: {name:?}")));
    }
    Ok(())
}

/// Resolve an internal OPC relationship URI to a normalized package part name.
/// This performs no filesystem or network access and refuses external/query URIs.
pub fn resolve_part_uri(source_part: &str, target: &str) -> Result<String, Error> {
    crate::images::resolve_part(source_part, target)
}
