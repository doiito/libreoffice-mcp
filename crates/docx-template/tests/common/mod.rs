#![allow(dead_code)]
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
pub const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

pub fn document(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:document xmlns:w=\"{W}\" xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\" xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\"><w:body>{body}<w:sectPr/></w:body></w:document>"
    )
}

pub fn parts(body: &str) -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([
        ("[Content_Types].xml".into(), format!("<Types xmlns=\"{CT}\"><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>").into_bytes()),
        ("_rels/.rels".into(), format!("<Relationships xmlns=\"{REL}\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>").into_bytes()),
        ("word/document.xml".into(), document(body).into_bytes()),
        ("word/styles.xml".into(), format!("<w:styles xmlns:w=\"{W}\"><w:style w:type=\"paragraph\" w:styleId=\"Body\"><w:rPr><w:rFonts w:eastAsia=\"宋体\"/></w:rPr></w:style></w:styles>").into_bytes()),
        ("word/numbering.xml".into(), format!("<w:numbering xmlns:w=\"{W}\"/>").into_bytes()),
        ("word/settings.xml".into(), format!("<w:settings xmlns:w=\"{W}\"/>").into_bytes()),
        ("word/_rels/document.xml.rels".into(), format!("<Relationships xmlns=\"{REL}\"/>").into_bytes()),
        ("customXml/item1.xml".into(), b"<custom preserve='yes'>{{name}}</custom>".to_vec()),
        ("word/media/unchanged.bin".into(), vec![0, 1, 2, 255]),
    ])
}

pub fn archive(parts: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    archive_method(parts, CompressionMethod::Stored)
}

pub fn archive_method(parts: &BTreeMap<String, Vec<u8>>, method: CompressionMethod) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(method),
        )
        .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn doc(body: &str) -> Vec<u8> {
    archive(&parts(body))
}

/// Independent consumer-side ZIP reader: does not call the engine's Package API.
pub fn unzip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts = BTreeMap::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        parts.insert(file.name().unwrap().into_owned(), bytes);
    }
    parts
}

/// Read visible text, interpreting OOXML breaks/tabs independently of FillReport.
pub fn visible(bytes: &[u8]) -> String {
    let text = std::str::from_utf8(bytes).unwrap();
    let doc = roxmltree::Document::parse(text).unwrap();
    let mut result = String::new();
    for n in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().namespace() == Some(W))
    {
        match n.tag_name().name() {
            "t" => result.push_str(n.text().unwrap_or("")),
            "br" => result.push('\n'),
            "tab" => result.push('\t'),
            _ => (),
        }
    }
    result
}

pub fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
