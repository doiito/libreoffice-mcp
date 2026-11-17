mod common;
use common::*;
use docx_template::{
    Error, FillOptions, Limits, TemplateValue, ValueKind, fill_template_values, parse_values_json,
};
use std::collections::BTreeMap;

fn value(items: &[&str]) -> BTreeMap<String, TemplateValue> {
    BTreeMap::from([(
        "items".into(),
        TemplateValue::List(items.iter().map(|s| (*s).into()).collect()),
    )])
}
fn fill(body: &str, items: &[&str]) -> docx_template::FillOutput {
    fill_template_values(&doc(body), &value(items), &FillOptions::default()).unwrap()
}
fn paragraphs(bytes: &[u8]) -> Vec<String> {
    let source = std::str::from_utf8(bytes).unwrap();
    let doc = roxmltree::Document::parse(source).unwrap();
    doc.descendants()
        .filter(|n| n.has_tag_name((W, "p")))
        .map(|p| {
            p.descendants()
                .filter(|n| n.has_tag_name((W, "t")))
                .filter_map(|n| n.text())
                .collect()
        })
        .collect()
}

#[test]
fn list_union_is_strict_bounded_and_v2_only() {
    let json = br#"{"schema_version":2,"values":{"items":{"type":"list","value":["a","b"]}}}"#;
    let values = parse_values_json(json).unwrap();
    assert_eq!(values, value(&["a", "b"]));
    assert_eq!(
        serde_json::to_value(&values["items"]).unwrap(),
        serde_json::json!({"type":"list","value":["a","b"]})
    );
    for invalid in [
        r#"{"schema_version":1,"values":{"items":{"type":"list","value":["x"]}}}"#,
        r#"{"items":{"type":"list","value":[]}}"#,
        r#"{"items":{"type":"list","value":[1]}}"#,
        r#"{"items":{"type":"list","value":[null]}}"#,
        r#"{"items":{"type":"list","value":["x"],"format":"x"}}"#,
        r#"{"items":{"type":"list","value":["x"],"locale":"en"}}"#,
        r#"{"items":{"type":"list","value":["x"],"value":["y"]}}"#,
        r#"{"items":{"type":"list","type":"text","value":["x"]}}"#,
    ] {
        assert!(parse_values_json(invalid.as_bytes()).is_err(), "{invalid}");
    }
    let max = serde_json::json!({"items":{"type":"list","value":vec!["";10000]}}).to_string();
    assert!(parse_values_json(max.as_bytes()).is_ok());
    let excess = serde_json::json!({"items":{"type":"list","value":vec!["";10001]}}).to_string();
    assert!(parse_values_json(excess.as_bytes()).is_err());
}

#[test]
fn numbered_list_inherits_exact_properties_and_keeps_unrelated_parts() {
    let ppr = "<w:pPr><w:pStyle w:val='Body'/><w:numPr><w:ilvl w:val='1'/><w:numId w:val='7'/></w:numPr><w:tabs><w:tab w:val='num' w:pos='720'/></w:tabs><w:ind w:left='720' w:hanging='360'/><w:spacing w:after='120'/></w:pPr>";
    let rpr = "<w:rPr><w:b/><w:rFonts w:eastAsia='宋体'/><w:color w:val='123456'/></w:rPr>";
    let body = format!(
        "<w:p xmlns:w14='http://schemas.microsoft.com/office/word/2010/wordml' w14:paraId='00000010' w14:textId='00000011'>{ppr}<w:r>{rpr}<w:t>{{{{it</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>ems}}}}</w:t></w:r></w:p>"
    );
    let mut original = parts(&body);
    original.insert("word/numbering.xml".into(),format!("<w:numbering xmlns:w='{W}'><w:abstractNum w:abstractNumId='2'><w:lvl w:ilvl='1'><w:start w:val='1'/><w:numFmt w:val='decimal'/><w:lvlText w:val='%2.'/></w:lvl></w:abstractNum><w:num w:numId='7'><w:abstractNumId w:val='2'/></w:num></w:numbering>").into_bytes());
    let bytes = archive(&original);
    let before = docx_template::sha256(&bytes);
    let result = fill_template_values(
        &bytes,
        &value(&["甲<&>", " 乙 ", "丙"]),
        &FillOptions::default(),
    )
    .unwrap();
    let after = unzip(result.bytes.as_ref().unwrap());
    assert_eq!(docx_template::sha256(&bytes), before);
    for (name, expected) in &original {
        if name != "word/document.xml" {
            assert_eq!(&after[name], expected, "{name}");
        }
    }
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert_eq!(xml.matches(ppr).count(), 3);
    assert_eq!(xml.matches(rpr).count(), 3);
    assert_eq!(xml.matches("w14:paraId=").count(), 1);
    assert_eq!(xml.matches("w14:textId=").count(), 1);
    assert_eq!(paragraphs(xml.as_bytes()), vec!["甲<&>", " 乙 ", "丙"]);
    assert_eq!(result.report.filled[0].value_kind, ValueKind::List);
    assert_eq!(
        result.report.filled[0].rendered_sha256,
        docx_template::sha256("甲<&>\n 乙 \n丙".as_bytes())
    );
    assert!(result.report.image_package_changes.is_empty());
}

#[test]
fn cdata_and_unprefixed_namespaces_render_items_without_touching_neighbors() {
    let original = parts(
        "<w:p><w:r><w:t>before</w:t></w:r></w:p><p xmlns='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><pPr><jc w:val='right'/></pPr><r><rPr><b/></rPr><t><![CDATA[{{items}}]]></t></r></p><w:p><w:r><w:t>after</w:t></w:r></w:p>",
    );
    let result = fill_template_values(
        &archive(&original),
        &value(&["<&>\nsecond\tcolumn", "last"]),
        &FillOptions::default(),
    )
    .unwrap();
    let output = unzip(result.bytes.as_ref().unwrap());
    let xml = &output["word/document.xml"];
    assert_eq!(visible(xml), "before<&>\nsecond\tcolumnlastafter");
    let s = std::str::from_utf8(xml).unwrap();
    assert!(s.contains("<w:p><w:r><w:t>before</w:t></w:r></w:p>"));
    assert!(s.contains("<w:p><w:r><w:t>after</w:t></w:r></w:p>"));
    assert_eq!(paragraphs(xml).len(), 4);
}

#[test]
fn one_item_and_many_items_enforce_the_same_structure() {
    let cases = [
        "<w:p><w:r><w:t>prefix {{items}}</w:t></w:r></w:p>",
        "<w:p><w:r><w:t>{{items}} </w:t></w:r></w:p>",
        "<w:p><w:r><w:t>{{items}}{{other}}</w:t></w:r></w:p>",
        "<w:p><w:r><w:t>{{items}}</w:t><w:br/></w:r></w:p>",
        "<w:p><w:r><w:tab/><w:t>{{items}}</w:t></w:r></w:p>",
        "<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>{{items}}</w:t></w:r></w:p>",
        "<w:p><w:bookmarkStart w:id='1' w:name='b'/><w:r><w:t>{{items}}</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
        "<w:p><w:r><w:fldChar w:fldCharType='begin'/></w:r><w:r><w:instrText>DATE</w:instrText></w:r><w:r><w:fldChar w:fldCharType='separate'/><w:t>{{items}}</w:t><w:fldChar w:fldCharType='end'/></w:r></w:p>",
        "<w:sdt><w:sdtPr><w:text w:multiLine='1'/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>{{items}}</w:t></w:r></w:p></w:sdtContent></w:sdt>",
        "<w:p><w:r customId='ok' id='identity'><w:t>{{items}}</w:t></w:r></w:p>",
    ];
    for body in cases {
        for items in [vec!["one"], vec!["one", "two"]] {
            assert!(
                fill_template_values(&doc(body), &value(&items), &FillOptions::default()).is_err(),
                "{body}"
            );
        }
    }
}

#[test]
fn named_sdt_never_accepts_even_a_single_list_item() {
    let body = "<w:sdt><w:sdtPr><w:alias w:val='items'/><w:text w:multiLine='1'/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>original</w:t></w:r></w:p></w:sdtContent></w:sdt>";
    assert!(fill_template_values(&doc(body), &value(&["one"]), &FillOptions::default()).is_err());
}

#[test]
fn list_defaults_missing_and_dry_run_preserve_existing_contracts() {
    let body = "<w:p><w:r><w:t>{{items}}</w:t></w:r></w:p>";
    let missing =
        fill_template_values(&doc(body), &BTreeMap::new(), &FillOptions::default()).unwrap();
    assert_eq!(
        visible(&unzip(missing.bytes.as_ref().unwrap())["word/document.xml"]),
        "{{items}}"
    );
    let options = FillOptions {
        default_values: value(&["default"]),
        ..Default::default()
    };
    let defaults = fill_template_values(&doc(body), &BTreeMap::new(), &options).unwrap();
    assert_eq!(
        visible(&unzip(defaults.bytes.as_ref().unwrap())["word/document.xml"]),
        "default"
    );
    let user = fill_template_values(&doc(body), &value(&["user"]), &options).unwrap();
    assert_eq!(
        visible(&unzip(user.bytes.as_ref().unwrap())["word/document.xml"]),
        "user"
    );
    let dry = fill_template_values(
        &doc(body),
        &value(&["one", "two"]),
        &FillOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(dry.bytes.is_none());
    assert_eq!(dry.report.filled[0].value_kind, ValueKind::List);
}

#[test]
fn list_items_obey_text_count_and_output_expansion_limits() {
    let bytes = doc("<w:p><w:r><w:t>{{items}}</w:t></w:r></w:p>");
    for items in [Vec::new(), vec!["\u{0}"], vec![""; 10001]] {
        assert!(fill_template_values(&bytes, &value(&items), &FillOptions::default()).is_err());
    }
    let options = FillOptions {
        limits: Limits {
            max_part_bytes: 1024,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(fill_template_values(&bytes, &value(&[&"a".repeat(1025)]), &options).is_err());
    assert!(matches!(
        fill_template_values(&bytes, &value(&vec!["x"; 100]), &options),
        Err(Error::Security {
            code: "OUTPUT_SIZE",
            ..
        })
    ));
    assert!(
        fill_template_values(
            &doc("<w:p><w:r><w:t>{{items:format=0}}</w:t></w:r></w:p>"),
            &value(&["one"]),
            &FillOptions::default()
        )
        .is_err()
    );
}

#[test]
fn list_in_table_cell_preserves_grid_and_terminal_paragraph() {
    let output = fill(
        "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w='2000'/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w='2000' w:type='dxa'/></w:tcPr><w:p><w:pPr><w:numPr><w:ilvl w:val='0'/><w:numId w:val='7'/></w:numPr></w:pPr><w:r><w:t>{{items}}</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        &["one", "two"],
    );
    let parts = unzip(output.bytes.as_ref().unwrap());
    let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    assert_eq!(paragraphs(xml.as_bytes()), vec!["one", "two"]);
    assert!(xml.contains("</w:p></w:tc>"));
    assert_eq!(xml.matches("<w:tc>").count(), 1);
    assert!(xml.contains("<w:tblGrid><w:gridCol w:w='2000'/></w:tblGrid>"));
}

#[test]
fn list_values_render_in_lexical_each_scopes_and_false_values_still_validate() {
    let body = "<w:p><w:r><w:t>{{#each rows}}</w:t></w:r></w:p><w:p><w:r><w:t>{{items}}</w:t></w:r></w:p><w:p><w:r><w:t>{{/each}}</w:t></w:r></w:p>";
    let values=parse_values_json(br#"{"rows":{"type":"rows","value":[{"items":{"type":"list","value":["a","b"]}},{"items":{"type":"list","value":["c"]}}]}}"#).unwrap();
    let result = fill_template_values(&doc(body), &values, &FillOptions::default()).unwrap();
    assert_eq!(
        paragraphs(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),
        vec!["a", "b", "c"]
    );
    assert!(
        result
            .report
            .filled
            .iter()
            .all(|f| f.value_kind == ValueKind::List && !f.block_path.is_empty())
    );
    let invalid = BTreeMap::from([
        ("enabled".into(), TemplateValue::Bool(false)),
        ("items".into(), TemplateValue::List(Vec::new())),
    ]);
    assert!(fill_template_values(&doc("<w:p><w:r><w:t>{{#if enabled}}</w:t></w:r></w:p><w:p><w:r><w:t>{{items}}</w:t></w:r></w:p><w:p><w:r><w:t>{{/if}}</w:t></w:r></w:p>"),&invalid,&FillOptions::default()).is_err());
}
