mod common;
use common::*;
use docx_template::{Error, Limits, document, sha256};
use serde_json::Value;

fn records(bytes: &[u8]) -> Vec<document::TextRecord> {
    bytes
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

#[test]
fn reads_information_and_supported_stories_without_changing_the_package() {
    let mut p = parts("<w:p><w:r><w:t>body</w:t></w:r></w:p>");
    p.insert("docProps/core.xml".into(),br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Title &amp; info</dc:title><dc:creator>Author</dc:creator></cp:coreProperties>"#.to_vec());
    p.insert(
        "word/header1.xml".into(),
        format!("<w:hdr xmlns:w='{W}'><w:p><w:r><w:t>header</w:t></w:r></w:p></w:hdr>")
            .into_bytes(),
    );
    p.insert("word/footnotes.xml".into(),format!("<w:footnotes xmlns:w='{W}'><w:footnote w:id='-1' w:type='separator'><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:footnote><w:footnote w:id='3'><w:p><w:r><w:t>note</w:t></w:r></w:p></w:footnote></w:footnotes>").into_bytes());
    let input = archive(&p);
    let original = input.clone();
    let info = document::info(&input, &Limits::default()).unwrap();
    assert_eq!(info.input_sha256, sha256(&input));
    assert_eq!(info.package_parts, p.len());
    assert_eq!(info.properties["title"].text, "Title & info");
    assert!(!info.properties["title"].truncated);
    let extraction = document::extract(&input, &Limits::default()).unwrap();
    let rows = records(&extraction.bytes);
    assert_eq!(
        rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        ["body", "note", "header"]
    );
    assert_eq!(rows[1].annotation_id.as_deref(), Some("3"));
    assert!(rows.iter().all(|r| !r.text.contains("{{name}}")));
    assert_eq!(extraction.report.sha256, sha256(&extraction.bytes));
    assert_eq!(
        document::extract(&input, &Limits::default()).unwrap().bytes,
        extraction.bytes
    );
    assert_eq!(input, original);
    assert_eq!(unzip(&input), p);
}

#[test]
fn extracts_logical_runs_revisions_field_display_math_and_textboxes_once() {
    let input = doc(
        "<w:p><w:r><w:t>中文&lt;</w:t><w:tab/><w:t>مرحبا</w:t><w:br/><w:t>שלום</w:t><w:noBreakHyphen/><w:softHyphen/></w:r><w:del><w:r><w:delText>deleted</w:delText><w:t>also deleted</w:t></w:r></w:del><w:moveFrom><w:r><w:t>old</w:t></w:r></w:moveFrom><w:ins><w:r><w:t>new</w:t></w:r></w:ins><w:r><w:instrText>DO NOT EXECUTE</w:instrText><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r><w:fldSimple w:instr='DATE'><w:r><w:t>stored date</w:t></w:r></w:fldSimple><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath><w:r><w:drawing><w:txbxContent><w:p><w:r><w:t>textbox</w:t></w:r></w:p></w:txbxContent></w:drawing></w:r><w:r><w:t>end</w:t></w:r></w:p>",
    );
    let out = document::extract(&input, &Limits::default()).unwrap();
    let rows = records(&out.bytes);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].text,
        "中文<\tمرحبا\nשלום\u{2011}\u{ad}newhiddenstored datexend"
    );
    assert_eq!(rows[1].text, "textbox");
    assert_eq!(
        document::info(&input, &Limits::default())
            .unwrap()
            .limitations["MATH_LINEARIZED"],
        1
    );
    assert!(out.report.text_policy.contains("hidden text included"));
}

#[test]
fn alternate_content_uses_only_fallback_and_unsupported_content_is_explicit() {
    let input = doc(
        "<mc:AlternateContent><mc:Choice Requires='w'><w:p><w:r><w:t>choice</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>fallback</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent>",
    );
    assert_eq!(
        records(&document::extract(&input, &Limits::default()).unwrap().bytes)[0].text,
        "fallback"
    );
    for body in [
        "<mc:AlternateContent><mc:Choice Requires='w'/></mc:AlternateContent>",
        "<w:altChunk/>",
        "<w:p><w:r><w:sym w:font='Wingdings' w:char='F0FC'/></w:r></w:p>",
    ] {
        let input = doc(body);
        assert!(
            !document::info(&input, &Limits::default())
                .unwrap()
                .limitations
                .is_empty()
        );
        assert!(matches!(
            document::extract(&input, &Limits::default()),
            Err(Error::Security {
                code: "EXTRACTION_UNSUPPORTED",
                ..
            })
        ));
    }
}

#[test]
fn preserves_nested_table_coordinates_grid_offsets_spans_and_vertical_merges() {
    let p = |text: &str| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>");
    let body = format!(
        "<w:tbl><w:tr><w:trPr><w:gridBefore w:val='1'/></w:trPr><w:tc><w:tcPr><w:gridSpan w:val='2'/><w:vMerge w:val='restart'/></w:tcPr>{}<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl></w:tc><w:tc>{}</w:tc></w:tr><w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr>{}</w:tc></w:tr></w:tbl>",
        p("outer"),
        p("inner"),
        p("second"),
        p("continued")
    );
    let rows = records(
        &document::extract(&doc(&body), &Limits::default())
            .unwrap()
            .bytes,
    );
    assert_eq!(
        rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        ["outer", "inner", "second", "continued"]
    );
    let outer = &rows[0].table_path[0];
    assert_eq!(
        (
            outer.table,
            outer.row,
            outer.cell,
            outer.column,
            outer.grid_span
        ),
        (0, 0, 0, 1, 2)
    );
    assert_eq!(outer.vertical_merge.as_deref(), Some("restart"));
    assert_eq!(rows[1].table_path.len(), 2);
    assert_eq!(rows[1].table_path[0], *outer);
    assert_eq!(rows[1].table_path[1].table, 1);
    assert_eq!(rows[2].table_path[0].cell, 1);
    assert_eq!(rows[2].table_path[0].column, 3);
    assert_eq!(rows[3].table_path[0].row, 1);
    assert_eq!(
        rows[3].table_path[0].vertical_merge.as_deref(),
        Some("continue")
    );
}

#[test]
fn long_unicode_paragraphs_are_complete_bounded_and_reconstructible() {
    let text = "中文<&>\t\nمرحبا🙂".repeat(5000);
    let input = doc(&format!(
        "<w:p><w:r><w:t>{}</w:t></w:r></w:p><w:p/>",
        escape(&text)
    ));
    let out = document::extract(&input, &Limits::default()).unwrap();
    let rows = records(&out.bytes);
    let mut reconstructed = String::new();
    let mut end = 0;
    for row in rows.iter().filter(|r| r.paragraph == 0) {
        assert_eq!(row.start_byte, end);
        assert_eq!(row.end_byte - row.start_byte, row.text.len() as u64);
        assert!(
            text.is_char_boundary(row.start_byte as usize)
                && text.is_char_boundary(row.end_byte as usize)
        );
        reconstructed.push_str(&row.text);
        end = row.end_byte;
    }
    assert_eq!(reconstructed, text);
    assert!(rows.len() > 10);
    assert_eq!(rows.iter().filter(|r| r.paragraph_complete).count(), 2);
    assert_eq!(rows.last().unwrap().text, "");
    assert_eq!(rows.last().unwrap().paragraph, 1);
    assert!(
        out.bytes
            .split(|b| *b == b'\n')
            .all(|line| line.len() < document::RECORD_LIMIT)
    );
    assert_eq!(out.report.records, rows.len());
    assert_eq!(out.report.paragraphs, 2);
}

#[test]
fn strict_namespaces_are_readable_and_metadata_truncation_is_explicit() {
    let mut p = parts("<w:p><w:r><w:t>strict</w:t></w:r></w:p>");
    let main = String::from_utf8(p["word/document.xml"].clone())
        .unwrap()
        .replace(W, "http://purl.oclc.org/ooxml/wordprocessingml/main");
    p.insert("word/document.xml".into(), main.into_bytes());
    p.insert("docProps/core.xml".into(),format!("<cp:coreProperties xmlns:cp='http://schemas.openxmlformats.org/package/2006/metadata/core-properties' xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:title>{}</dc:title></cp:coreProperties>","中".repeat(4000)).into_bytes());
    let input = archive(&p);
    let info = document::info(&input, &Limits::default()).unwrap();
    assert!(info.properties["title"].truncated);
    assert_eq!(info.properties["title"].text.len(), 4095);
    assert_eq!(
        records(&document::extract(&input, &Limits::default()).unwrap().bytes)[0].text,
        "strict"
    );
    assert!(serde_json::to_vec(&info).unwrap().len() < 64 * 1024);
}

#[test]
fn rejects_ambiguous_table_metadata_story_roots_and_duplicate_core_properties() {
    for prop in [
        "<w:gridSpan w:val='0'/>",
        "<w:gridSpan w:val='16385'/>",
        "<w:gridSpan w:val='-1'/>",
        "<w:gridSpan w:val='2'/><w:gridSpan w:val='3'/>",
        "<w:vMerge w:val='bad'/>",
    ] {
        let input = doc(&format!(
            "<w:tbl><w:tr><w:tc><w:tcPr>{prop}</w:tcPr><w:p/></w:tc></w:tr></w:tbl>"
        ));
        assert!(
            matches!(
                document::extract(&input, &Limits::default()),
                Err(Error::Security {
                    code: "DOCUMENT_STRUCTURE",
                    ..
                })
            ),
            "{prop}"
        );
    }
    let mut p = parts("<w:p/>");
    p.insert(
        "word/header1.xml".into(),
        format!("<w:styles xmlns:w='{W}'/>").into_bytes(),
    );
    assert!(document::info(&archive(&p), &Limits::default()).is_err());
    p.remove("word/header1.xml");
    p.insert("docProps/core.xml".into(),br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>A</dc:title><dc:title>B</dc:title></cp:coreProperties>"#.to_vec());
    assert!(document::info(&archive(&p), &Limits::default()).is_err());
    p.remove("docProps/core.xml");
    for id in [None, Some("".to_owned()), Some("a".repeat(129))] {
        let attribute = id.map_or_else(String::new, |id| format!(" w:id='{id}'"));
        p.insert("word/comments.xml".into(),format!("<w:comments xmlns:w='{W}'><w:comment{attribute}><w:p><w:r><w:t>comment</w:t></w:r></w:p></w:comment></w:comments>").into_bytes());
        assert!(matches!(
            document::extract(&archive(&p), &Limits::default()),
            Err(Error::Security {
                code: "DOCUMENT_STRUCTURE",
                ..
            })
        ));
    }
}

#[test]
fn package_security_applies_before_any_information_or_extraction() {
    let mut p = parts("<w:p/>");
    p.insert("word/vbaProject.bin".into(), vec![1]);
    for input in [
        archive(&p),
        b"not a docx".to_vec(),
        doc("<!DOCTYPE x><w:p/>"),
    ] {
        assert!(document::info(&input, &Limits::default()).is_err());
        assert!(document::extract(&input, &Limits::default()).is_err());
    }
    let out = document::extract(
        &doc("<w:p><w:r><w:t>safe</w:t></w:r></w:p>"),
        &Limits::default(),
    )
    .unwrap();
    for line in out.bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let value: Value = serde_json::from_slice(line).unwrap();
        assert_eq!(value["text"], "safe");
    }
}

#[test]
fn information_bounds_story_samples_but_counts_every_story() {
    let mut p = parts("<w:p/>");
    for index in 0..100 {
        let name = format!("word/header{}{}.xml", "1".repeat(800), index);
        p.insert(
            name,
            format!("<w:hdr xmlns:w='{W}'><w:p/></w:hdr>").into_bytes(),
        );
    }
    let info = document::info(&archive(&p), &Limits::default()).unwrap();
    assert_eq!(info.story_count, 101);
    assert_eq!(info.paragraphs, 101);
    assert!(info.stories_truncated);
    assert!(info.stories.len() < 101);
    assert_eq!(info.stories[0].part, "word/document.xml");
    assert!(serde_json::to_vec(&info).unwrap().len() < 96 * 1024);
}

#[test]
fn document_request_accepts_only_implemented_actions_and_known_fields() {
    assert!(serde_json::from_str::<document::Request>(r#"{"op":"info"}"#).is_ok());
    assert!(serde_json::from_str::<document::Request>(r#"{"op":"extract_text"}"#).is_ok());
    for bad in [
        r#"{"op":"create"}"#,
        r#"{"op":"info","extra":true}"#,
        r#"{"op":"info","op":"extract_text"}"#,
    ] {
        assert!(
            serde_json::from_str::<document::Request>(bad).is_err(),
            "{bad}"
        );
    }
}
