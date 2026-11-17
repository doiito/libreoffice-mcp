mod common;
use common::*;
use docx_template::{Error, FillOptions, Limits, Package, analyze_template};
use std::collections::BTreeMap;

fn error_code(error: Error) -> String {
    match error {
        Error::Security { code, .. } => code.into(),
        e => panic!("expected security rejection, got {e}"),
    }
}

#[test]
fn rejects_ole_disguise_and_missing_opc_identity() {
    assert_eq!(
        error_code(Package::read(&[0xd0, 0xcf, 0x11, 0xe0, 0, 0], &Limits::default()).unwrap_err()),
        "OLE2_DISGUISED"
    );
    assert!(Package::read(b"not a ZIP", &Limits::default()).is_err());
    for missing in ["[Content_Types].xml", "_rels/.rels", "word/document.xml"] {
        let mut p = parts("");
        p.remove(missing);
        assert!(
            Package::read(&archive(&p), &Limits::default()).is_err(),
            "{missing}"
        );
    }
    let mut p = parts("");
    p.insert("word/document.xml".into(), b"<document/>".to_vec());
    assert_eq!(
        error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
        "NOT_DOCX"
    );
}

#[test]
fn rejects_spoofed_content_types_and_root_relationships() {
    let main_type =
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
    let office =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
    let mut p = parts("");
    p.insert(
        "[Content_Types].xml".into(),
        format!("<Types xmlns='{CT}'><Default Extension='rels' ContentType='application/vnd.openxmlformats-package.relationships+xml'/><Default Extension='xml' ContentType='application/xml'/><Fake><Override PartName='/word/document.xml' ContentType='{main_type}'/></Fake></Types>").into_bytes(),
    );
    assert_eq!(
        error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
        "NOT_DOCX"
    );

    let mut p = parts("");
    p.insert(
        "[Content_Types].xml".into(),
        format!("<Types xmlns='{CT}'><Default Extension='rels' ContentType='application/xml'/><Override PartName='/word/document.xml' ContentType='{main_type}'/></Types>").into_bytes(),
    );
    assert_eq!(
        error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
        "NOT_DOCX"
    );

    let mut p = parts("");
    p.insert(
        "_rels/.rels".into(),
        format!("<Fake xmlns='urn:wrong'><Relationships xmlns='{REL}'><Relationship Id='rId1' Type='{office}' Target='word/document.xml'/></Relationships></Fake>").into_bytes(),
    );
    assert_eq!(
        error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
        "OPC_RELATIONSHIP"
    );

    let mut p = parts("");
    p.insert(
        "_rels/.rels".into(),
        format!("<Relationships xmlns='{REL}'><Relationship Id='rId1' Type='{office}' Target='word/document.xml'/><Relationship Id='rId2' Type='{office}' Target='/word/document.xml'/></Relationships>").into_bytes(),
    );
    assert_eq!(
        error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
        "NOT_DOCX"
    );
}

#[test]
fn validates_main_document_relationship_targets_and_references() {
    let image = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
    let mut p = parts("");
    p.insert("word/media/a.png".into(), b"image bytes".to_vec());
    p.insert(
        "word/_rels/document.xml.rels".into(),
        format!("<Relationships xmlns='{REL}'><Relationship Id='rId7' Type='{image}' Target='media/a.png'/></Relationships>").into_bytes(),
    );
    p.insert("word/document.xml".into(), document("<w:p><w:r><w:drawing xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships' r:embed='rId7'/></w:r></w:p>").into_bytes());
    Package::read(&archive(&p), &Limits::default()).unwrap();

    let mut missing = p.clone();
    missing.remove("word/media/a.png");
    let analysis = analyze_template(&archive(&missing), &FillOptions::default()).unwrap();
    assert!(
        analysis
            .warnings
            .iter()
            .any(|w| w.code == "BROKEN_RELATIONSHIP")
    );

    let mut duplicate = p.clone();
    duplicate.insert("word/_rels/document.xml.rels".into(), format!("<Relationships xmlns='{REL}'><Relationship Id='rId7' Type='{image}' Target='media/a.png'/><Relationship Id='rId7' Type='{image}' Target='media/a.png'/></Relationships>").into_bytes());
    assert_eq!(
        error_code(Package::read(&archive(&duplicate), &Limits::default()).unwrap_err()),
        "OPC_RELATIONSHIP"
    );

    let mut wrong_namespace = p.clone();
    wrong_namespace.insert("word/_rels/document.xml.rels".into(), format!("<Relationships xmlns='urn:wrong'><Relationship Id='rId7' Type='{image}' Target='media/a.png'/></Relationships>").into_bytes());
    assert_eq!(
        error_code(Package::read(&archive(&wrong_namespace), &Limits::default()).unwrap_err()),
        "OPC_RELATIONSHIP"
    );

    let mut escaped = p.clone();
    escaped.insert("word/_rels/document.xml.rels".into(), format!("<Relationships xmlns='{REL}'><Relationship Id='rId7' Type='{image}' Target='../../outside.png'/></Relationships>").into_bytes());
    assert_eq!(
        error_code(Package::read(&archive(&escaped), &Limits::default()).unwrap_err()),
        "OPC_RELATIONSHIP"
    );

    let mut unbound = p.clone();
    unbound.insert("word/document.xml".into(), document("<w:p><w:r><w:drawing xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships' r:embed='rIdMissing'/></w:r></w:p>").into_bytes());
    let analysis = analyze_template(&archive(&unbound), &FillOptions::default()).unwrap();
    assert!(
        analysis
            .warnings
            .iter()
            .any(|w| w.code == "BROKEN_RELATIONSHIP")
    );

    let mut invalid_mode = p;
    invalid_mode.insert("word/_rels/document.xml.rels".into(), format!("<Relationships xmlns='{REL}'><Relationship Id='rId7' Type='{image}' Target='media/a.png' TargetMode='external'/></Relationships>").into_bytes());
    assert_eq!(
        error_code(Package::read(&archive(&invalid_mode), &Limits::default()).unwrap_err()),
        "OPC_RELATIONSHIP"
    );
}

#[test]
fn accepts_all_user_reference_docx_packages() {
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/word_samples");
    let files = std::fs::read_dir(samples)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "docx")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        files.len(),
        7,
        "reference corpus changed; review new templates"
    );
    for path in files {
        let bytes = std::fs::read(&path).unwrap();
        Package::read(&bytes, &Limits::default())
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
}

#[test]
fn rejects_unsafe_entry_names_and_case_collisions() {
    for name in [
        "../escape.xml",
        "/absolute.xml",
        "word/../escape.xml",
        "word\\escape.xml",
        "C:escape.xml",
        "word//name.xml",
        "word/%2e%2e/escape.xml",
    ] {
        let mut p = parts("");
        p.insert(name.into(), b"<test/>".to_vec());
        assert_eq!(
            error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
            "ZIP_PATH",
            "{name}"
        );
    }
    let mut p = parts("");
    p.insert("word/Styles.xml".into(), b"<styles/>".to_vec());
    assert_eq!(
        error_code(Package::read(&archive(&p), &Limits::default()).unwrap_err()),
        "ZIP_DUPLICATE"
    );
    // Create exact duplicate names by patching equal-length local/central names.
    let mut p = parts("");
    p.insert("customXml/item2.xml".into(), b"<second/>".to_vec());
    let bytes = archive(&p);
    let mut duplicate = bytes.clone();
    for i in 0..=bytes.len() - b"customXml/item2.xml".len() {
        if bytes[i..].starts_with(b"customXml/item2.xml") {
            duplicate[i..i + b"customXml/item1.xml".len()].copy_from_slice(b"customXml/item1.xml");
        }
    }
    assert!(Package::read(&duplicate, &Limits::default()).is_err());
}

#[test]
fn rejects_all_resource_limit_excesses_and_crc_corruption() {
    let input = doc("<w:p><w:r><w:t>{{name}}</w:t></w:r></w:p>");
    let limits = [
        Limits {
            max_zip_bytes: input.len() - 1,
            ..Default::default()
        },
        Limits {
            max_total_bytes: 20,
            ..Default::default()
        },
        Limits {
            max_part_bytes: 50,
            ..Default::default()
        },
        Limits {
            max_parts: 2,
            ..Default::default()
        },
    ];
    for limit in limits {
        assert!(Package::read(&input, &limit).is_err());
    }
    let mut p = parts("");
    p.insert("word/media/bomb.bin".into(), vec![b'A'; 300_000]);
    assert_eq!(
        error_code(
            Package::read(
                &archive_method(&p, zip::CompressionMethod::Deflated),
                &Limits::default()
            )
            .unwrap_err()
        ),
        "ZIP_RATIO"
    );
    let mut corrupted = input.clone();
    let needle = b"<custom preserve='yes'>";
    let pos = input
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    corrupted[pos] = b'!';
    assert!(Package::read(&corrupted, &Limits::default()).is_err());
}

#[test]
fn rejects_encrypted_and_symlink_entries() {
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.add_symlink("evil", "/etc/passwd", SimpleFileOptions::default())
        .unwrap();
    assert!(Package::read(&zip.finish().unwrap().into_inner(), &Limits::default()).is_err());
    let mut encrypted = doc("");
    // Set encryption bits in local and central headers. No decryption is attempted.
    let original = encrypted.clone();
    for i in 0..original.len().saturating_sub(10) {
        if original[i..].starts_with(b"PK\x03\x04") {
            encrypted[i + 6] |= 1;
        }
        if original[i..].starts_with(b"PK\x01\x02") {
            encrypted[i + 8] |= 1;
        }
    }
    assert!(Package::read(&encrypted, &Limits::default()).is_err());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("x", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"x").unwrap();
}

#[test]
fn rejects_macro_signature_names_and_semantic_declarations() {
    for name in [
        "word/vbaProject.bin",
        "_xmlsignatures/sig1.xml",
        "word/_xmlsignatures/sig1.xml",
        "word/activeX/activeX1.bin",
        "word/embeddings/object.bin",
    ] {
        let mut p = parts("");
        p.insert(name.into(), b"<payload/>".to_vec());
        assert!(
            Package::read(&archive(&p), &Limits::default()).is_err(),
            "{name}"
        );
    }
    for typ in [
        "application/vnd.ms-office.vbaProject",
        "application/vnd.ms-word.document.macroEnabled.main+xml",
        "application/vnd.openxmlformats-package.digital-signature-xmlsignature+xml",
    ] {
        let mut p = parts("");
        p.insert("customXml/payload.xml".into(), format!("<Types xmlns='{CT}'><Override PartName='/renamed.bin' ContentType='{typ}'/></Types>").into_bytes());
        assert!(
            Package::read(&archive(&p), &Limits::default()).is_err(),
            "{typ}"
        );
    }
    let mut p = parts("");
    p.insert("customXml/_rels/item1.xml.rels".into(), format!("<Relationships xmlns='{REL}'><Relationship Id='r' Type='http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/signature' Target='../renamed.xml'/></Relationships>").into_bytes());
    assert!(Package::read(&archive(&p), &Limits::default()).is_err());
}

#[test]
fn rejects_dtd_entities_malformed_xml_encoding_and_unbound_prefix() {
    for xml in [
        "<!DOCTYPE x [<!ENTITY a SYSTEM 'file:///etc/passwd'>]><x>&a;</x>",
        "<!DOCTYPE x><x/>",
        "<x>&undefined;</x>",
        "<x><y></x>",
        "<x/><y/>",
        "<x a='1' a='2'/>",
        "<unbound:x/>",
        "<?xml version='1.0' encoding='UTF-16'?><x/>",
        "<x>\u{1}</x>",
    ] {
        let mut p = parts("");
        p.insert("customXml/attack.xml".into(), xml.as_bytes().to_vec());
        assert!(
            Package::read(&archive(&p), &Limits::default()).is_err(),
            "{xml}"
        );
    }
    let p = doc("<w:p><w:r><w:t>text</w:t></w:r></w:p>");
    assert!(
        Package::read(
            &p,
            &Limits {
                max_xml_depth: 2,
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        Package::read(
            &p,
            &Limits {
                max_xml_nodes: 2,
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn rejects_split_dde_and_records_external_links_without_fetching() {
    let p = doc(
        "<w:p><w:r><w:instrText> dd</w:instrText></w:r><w:r><w:instrText>eAuto cmd </w:instrText></w:r></w:p>",
    );
    assert_eq!(
        error_code(Package::read(&p, &Limits::default()).unwrap_err()),
        "DDE_FIELD"
    );
    // Substrings in a legitimate field name are not field commands.
    let benign = doc("<w:p><w:r><w:instrText>MERGEFIELD ADDED_NAME</w:instrText></w:r></w:p>");
    Package::read(&benign, &Limits::default()).unwrap();
    let mut strict = parts("<w:p><w:r><w:instrText>DDEAUTO cmd</w:instrText></w:r></w:p>");
    let main = std::str::from_utf8(&strict["word/document.xml"])
        .unwrap()
        .replace(W, "http://purl.oclc.org/ooxml/wordprocessingml/main");
    strict.insert("word/document.xml".into(), main.into_bytes());
    assert_eq!(
        error_code(Package::read(&archive(&strict), &Limits::default()).unwrap_err()),
        "DDE_FIELD"
    );
    let mut uppercase = parts("");
    uppercase.insert(
        "customXml/attack.XML".into(),
        format!("<w:p xmlns:w='{W}'><w:r><w:instrText>DDE cmd</w:instrText></w:r></w:p>")
            .into_bytes(),
    );
    assert_eq!(
        error_code(Package::read(&archive(&uppercase), &Limits::default()).unwrap_err()),
        "DDE_FIELD"
    );
    let mut p = parts("");
    p.insert("word/settings.xml".into(), format!("<w:settings xmlns:w='{W}'><w:attachedTemplate/><w:documentProtection w:edit='readOnly'/></w:settings>").into_bytes());
    p.insert("word/_rels/settings.xml.rels".into(), format!("<Relationships xmlns='{REL}'><Relationship Id='r1' Type='template' TargetMode='External' Target='http://127.0.0.1:9/unreachable'/></Relationships>").into_bytes());
    let analysis = analyze_template(&archive(&p), &FillOptions::default()).unwrap();
    assert!(
        analysis
            .warnings
            .iter()
            .any(|w| w.code == "EXTERNAL_RELATIONSHIP")
    );
    assert!(
        analysis
            .warnings
            .iter()
            .any(|w| w.code == "TEMPLATE_OR_PROTECTION")
    );
    assert!(
        analysis
            .unknown_parts
            .contains(&"customXml/item1.xml".into())
    );
}

#[test]
fn rejects_overlapping_zip_entry_data() {
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("one.bin", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"shared data").unwrap();
    zip.shallow_copy_file("one.bin", "two.bin").unwrap();
    let input = zip.finish().unwrap().into_inner();
    assert_eq!(
        error_code(Package::read(&input, &Limits::default()).unwrap_err()),
        "ZIP_OVERLAP"
    );
}

#[test]
fn package_limits_cannot_be_disabled_with_zero() {
    let empty = archive(&BTreeMap::from([("x".into(), vec![])]));
    assert!(matches!(
        Package::read(
            &empty,
            &Limits {
                max_parts: 0,
                ..Default::default()
            }
        ),
        Err(Error::Config(_))
    ));
}
