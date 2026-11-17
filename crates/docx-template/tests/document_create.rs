mod common;
use common::*;
use docx_template::{
    Limits, document,
    document_create::{self, NewDocument},
    sha256,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn spec(value: Value) -> NewDocument {
    serde_json::from_value(value).unwrap()
}
#[test]
fn creates_real_opc_with_unicode_styles_lists_tables_headers_and_page_properties() {
    let cell = json!({"grid_span":2,"blocks":[{"kind":"paragraph","runs":[{"text":"合并格"}]}]});
    let table =
        json!({"kind":"table","column_widths":[2000,2000],"rows":[{"header":true,"cells":[cell]}]});
    let paragraph = json!({"kind":"paragraph","style":"heading1","alignment":"center","runs":[{"text":"中文<&>🙂\r\n新行\t表","format":{"bold":true,"italic":true,"underline":true,"half_points":28,"color":"ff0022","font":"宋体","language":"zh-CN"}}]});
    let spec = spec(
        json!({"properties":{"title":"标题<&>","creator":"创建者"},"page":{"paper":"letter","orientation":"landscape","left":720},
        "header":[{"kind":"paragraph","runs":[{"text":"页眉"}]}],"footer":[{"kind":"paragraph","runs":[{"text":"页脚"}]}],
        "body":[paragraph,{"kind":"paragraph","list":"decimal","runs":[{"text":"列表"}]},table]}),
    );
    let out = document_create::create(&spec, &Limits::default()).unwrap();
    let parts = unzip(&out.bytes);
    assert_eq!(
        visible(&parts["word/document.xml"]),
        "中文<&>🙂\n新行\t表列表合并格"
    );
    assert_eq!(visible(&parts["word/header1.xml"]), "页眉");
    assert_eq!(visible(&parts["word/footer1.xml"]), "页脚");
    assert_eq!(out.report.tables, 1);
    assert_eq!(out.report.paragraphs, 5);
    assert_eq!(out.report.output_sha256, sha256(&out.bytes));
    assert!(out.report.input_sha256.is_none());
    let main =
        roxmltree::Document::parse(std::str::from_utf8(&parts["word/document.xml"]).unwrap())
            .unwrap();
    let page = main
        .descendants()
        .find(|n| n.has_tag_name((W, "pgSz")))
        .unwrap();
    assert_eq!(page.attribute((W, "w")), Some("15840"));
    assert_eq!(page.attribute((W, "h")), Some("12240"));
    let list = main
        .descendants()
        .find(|n| n.has_tag_name((W, "numPr")))
        .unwrap()
        .parent()
        .unwrap();
    assert_eq!(
        list.children()
            .filter(|n| n.is_element())
            .map(|n| n.tag_name().name())
            .collect::<Vec<_>>(),
        ["pStyle", "numPr", "jc"]
    );
    assert_eq!(
        document::info(&out.bytes, &Limits::default())
            .unwrap()
            .properties["title"]
            .text,
        "标题<&>"
    );
    for (relfile, base) in [
        ("_rels/.rels", ""),
        ("word/_rels/document.xml.rels", "word/"),
    ] {
        let rels =
            roxmltree::Document::parse(std::str::from_utf8(&parts[relfile]).unwrap()).unwrap();
        let mut ids = BTreeSet::new();
        for rel in rels.root_element().children().filter(|n| n.is_element()) {
            assert!(ids.insert(rel.attribute("Id").unwrap()));
            assert!(parts.contains_key(&format!("{base}{}", rel.attribute("Target").unwrap())));
            assert!(rel.attribute("TargetMode").is_none());
        }
    }
}
#[test]
fn empty_creation_is_deterministic_and_every_part_has_a_content_type() {
    let a = document_create::create(&NewDocument::default(), &Limits::default()).unwrap();
    assert_eq!(
        a.bytes,
        document_create::create(&NewDocument::default(), &Limits::default())
            .unwrap()
            .bytes
    );
    assert_eq!(a.report.paragraphs, 1);
    let parts = unzip(&a.bytes);
    let types =
        roxmltree::Document::parse(std::str::from_utf8(&parts["[Content_Types].xml"]).unwrap())
            .unwrap();
    for name in parts.keys().filter(|n| n.as_str() != "[Content_Types].xml") {
        assert!(types.descendants().any(|n| n.attribute("PartName")
            == Some(format!("/{name}").as_str())
            || n.attribute("Extension") == name.rsplit('.').next()));
    }
}
#[test]
fn validates_table_grid_vertical_merge_continuations_and_nested_cell_paragraphs() {
    let valid = spec(
        json!({"body":[{"kind":"table","column_widths":[1000,1000],"rows":[
        {"cells":[{"grid_span":2,"vertical_merge":"restart","blocks":[{"kind":"paragraph","runs":[{"text":"anchor"}]}]}]},
        {"cells":[{"grid_span":2,"vertical_merge":"continue"}]}]}]}),
    );
    let output = document_create::create(&valid, &Limits::default()).unwrap();
    assert_eq!(output.report.tables, 1);
    assert_eq!(output.report.paragraphs, 2);
    let mut value = serde_json::to_value(&valid).unwrap();
    value["body"][0]["rows"][1]["cells"][0]["blocks"] =
        json!([{"kind":"paragraph","runs":[{"text":"cannot occupy continuation"}]}]);
    assert!(document_create::create(&spec(value), &Limits::default()).is_err());
    let nested = spec(
        json!({"body":[{"kind":"table","column_widths":[1000],"rows":[{"cells":[{"blocks":[{"kind":"table","column_widths":[500],"rows":[{"cells":[{}]}]}]}]}]}]}),
    );
    let output = document_create::create(&nested, &Limits::default()).unwrap();
    assert_eq!((output.report.tables, output.report.paragraphs), (2, 2));
}
#[test]
fn unsafe_invalid_or_over_budget_creation_requests_are_not_rendered() {
    for value in [
        json!({"page":{"left":u32::MAX}}),
        json!({"body":[{"kind":"paragraph","runs":[{"text":"bad\u{1}"}]}]}),
        json!({"body":[{"kind":"paragraph","runs":[{"text":"x","format":{"color":"<bad>"}}]}]}),
        json!({"body":[{"kind":"table","column_widths":[10,20],"rows":[{"cells":[{}]}]}]}),
        json!({"body":[{"kind":"table","column_widths":[10],"rows":[{"cells":[{"vertical_merge":"continue"}]}]}]}),
        json!({"properties":{"title":"x".repeat(4097)}}),
    ] {
        assert!(document_create::create(&spec(value), &Limits::default()).is_err());
    }
    let too_many = spec(json!({"body":vec![json!({"kind":"paragraph"});10001]}));
    assert!(document_create::validate(&too_many).is_err());
    let small = Limits {
        max_zip_bytes: 100,
        ..Limits::default()
    };
    assert!(document_create::create(&NewDocument::default(), &small).is_err());
    for bad in [
        json!({"unexpected":1}),
        json!({"body":[{"kind":"paragraph","unexpected":1}]}),
        json!({"page":{"paper":"A4"}}),
    ] {
        assert!(serde_json::from_value::<NewDocument>(bad).is_err());
    }
}
#[test]
fn saving_a_snapshot_preserves_original_zip_bytes_and_checks_source_digest() {
    let input = archive_method(
        &parts("<w:p><w:r><w:t>unchanged</w:t></w:r></w:p>"),
        zip::CompressionMethod::Deflated,
    );
    let output = document_create::snapshot(&input, &sha256(&input), &Limits::default()).unwrap();
    assert_eq!(output.bytes, input);
    assert_eq!(
        output.report.input_sha256.as_deref(),
        Some(sha256(&input).as_str())
    );
    assert!(document_create::snapshot(&input, &"0".repeat(64), &Limits::default()).is_err());
}
