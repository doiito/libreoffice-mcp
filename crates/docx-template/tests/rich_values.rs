mod common;
use common::*;
use docx_template::{
    Error, FillOptions, TemplateValue, analyze_template, fill_template_values, parse_values_json,
};
use std::collections::BTreeMap;

#[test]
fn localized_abbreviations_use_calendar_data_instead_of_truncating_full_names() {
    for (locale, expected) in [
        ("fr-FR", "jeu. 29 oct. 2026"),
        ("de-DE", "Do. 29 Okt. 2026"),
        ("zh-CN", "周四 29 10月 2026"),
        ("en-US", "Thu 29 Oct 2026"),
    ] {
        let values=serde_json::json!({"x":{"type":"date","value":"2026-10-29","format":"ddd d MMM yyyy","locale":locale}}).to_string();
        let (xml, _) = fill(
            "<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>",
            &values,
            &FillOptions::default(),
        );
        assert_eq!(visible(&xml), expected);
    }
}

#[test]
fn large_text_uses_only_edit_endpoints_and_tag_reports_have_a_hard_bound() {
    let prefix = "a".repeat(400_000);
    let suffix = "z".repeat(100_000);
    let body = format!("<w:p><w:r><w:t><![CDATA[{prefix}{{{{x}}}}{suffix}]]></w:t></w:r></w:p>");
    let (xml, _) = fill(&body, r#"{"x":"value"}"#, &FillOptions::default());
    assert_eq!(visible(&xml), format!("{prefix}value{suffix}"));
    let options = FillOptions {
        limits: docx_template::Limits {
            max_tag_occurrences: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    let boundary = doc("<w:p><w:r><w:t>{{a}}{{b}} suffix</w:t></w:r></w:p>");
    assert_eq!(analyze_template(&boundary, &options).unwrap().tags.len(), 2);
    let many = doc("<w:p><w:r><w:t>{{a}}{{b}}{{c}}</w:t></w:r></w:p>");
    assert!(matches!(
        analyze_template(&many, &options),
        Err(Error::Security {
            code: "TAG_LIMIT",
            ..
        })
    ));
    let many_paragraphs = doc(
        "<w:p><w:r><w:t>{{a}}</w:t></w:r></w:p><w:p><w:r><w:t>{{b}}</w:t></w:r></w:p><w:p><w:r><w:t>{{c}}</w:t></w:r></w:p>",
    );
    assert!(matches!(
        analyze_template(&many_paragraphs, &options),
        Err(Error::Security {
            code: "TAG_LIMIT",
            ..
        })
    ));
}

#[test]
fn all_number_sections_are_validated_and_rendered_digest_matches_normalized_text() {
    let values =
        parse_values_json(br###"{"x":{"type":"number","value":1,"format":"0.00;bad"}}"###).unwrap();
    assert!(
        fill_template_values(
            &doc("<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>"),
            &values,
            &FillOptions::default()
        )
        .is_err()
    );
    let (xml, report) = fill(
        "<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>",
        r###"{"x":"a\r\nb\rc"}"###,
        &FillOptions::default(),
    );
    assert_eq!(visible(&xml), "a\nb\nc");
    assert_eq!(
        report.filled[0].rendered_sha256,
        docx_template::sha256("a\nb\nc".as_bytes())
    );
    assert_eq!(
        report.filled[0].value_sha256,
        docx_template::sha256("a\r\nb\rc".as_bytes())
    );
}

#[test]
fn duplicate_keys_and_private_number_objects_cannot_bypass_the_value_schema() {
    for json in [
        r###"{"x":"a","x":"b"}"###,
        r###"{"x":"a","\u0078":"b"}"###,
        r###"{"schema_version":2,"schema_version":1,"values":{}}"###,
        r###"{"schema_version":2,"values":{"x":"a","x":"b"}}"###,
        r###"{"x":{"type":"number","value":1,"value":2}}"###,
        r###"{"x":{"type":"number","type":"text","value":"1"}}"###,
        r###"{"x":{"type":"number","value":{"$serde_json::private::Number":"1"}}}"###,
        r###"{"x":{"type":"number","value":1,"format":null}}"###,
        r###"{"x":{"type":"text","value":"1","format":"0"}}"###,
    ] {
        assert!(parse_values_json(json.as_bytes()).is_err(), "{json}");
    }
}

fn fill(body: &str, json: &str, options: &FillOptions) -> (Vec<u8>, docx_template::FillReport) {
    let values = parse_values_json(json.as_bytes()).unwrap();
    let result = fill_template_values(&doc(body), &values, options).unwrap();
    (
        unzip(result.bytes.as_ref().unwrap())["word/document.xml"].clone(),
        result.report,
    )
}

#[test]
fn strict_versioned_union_rejects_unknown_and_preserves_json_decimal_lexemes() {
    for invalid in [
        r###"{"schema_version":3,"values":{}}"###,
        r###"{"schema_version":1,"values":{"x":{"type":"text","value":"no"}}}"###,
        r###"{"schema_version":2,"values":{},"other":true}"###,
        r###"{"x":{"type":"text","value":"x","other":1}}"###,
        r###"{"x":{"type":"image","path":"x"}}"###,
        r###"{"x":true}"###,
        r###"{"x":12}"###,
        r###"{"x":{"type":"number","value":null}}"###,
    ] {
        assert!(parse_values_json(invalid.as_bytes()).is_err(), "{invalid}");
    }
    let (xml, _) = fill(
        "<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>",
        r###"{"schema_version":2,"values":{"x":{"type":"number","value":9007199254740993,"format":"#,##0"}}}"###,
        &FillOptions::default(),
    );
    assert_eq!(visible(&xml), "9,007,199,254,740,993");
    let map = parse_values_json(br###"{"schema_version":1,"values":{"x":"legacy"}}"###).unwrap();
    assert!(matches!(&map["x"],TemplateValue::Text(v) if v=="legacy"));
}

#[test]
fn exact_decimal_rounding_grouping_percent_and_negative_formats() {
    let cases = [
        ("1.005", "0.00", "1.01"),
        ("-1.005", "0.00", "-1.01"),
        ("9.995", "0.00", "10.00"),
        ("0.0005", "0.000", "0.001"),
        ("0.00004", "0.00", "0.00"),
        ("1200000", "#,##0.00", "1,200,000.00"),
        ("1.234e3", "0.00", "1234.00"),
        ("1e-4", "0.0000", "0.0001"),
        ("1.2", "0000.00##", "0001.20"),
        ("0.12345", "0.0%", "12.3%"),
        ("0.12", "0.00'%'", "0.12%"),
        ("-1200.005", "#,##0.00;(#,##0.00)", "(1,200.01)"),
        ("1.23", "'USD '0.00", "USD 1.23"),
    ];
    for (number, format, expected) in cases {
        let json =
            serde_json::json!({"x":{"type":"number","value":number,"format":format}}).to_string();
        let (xml, _) = fill(
            "<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>",
            &json,
            &FillOptions::default(),
        );
        assert_eq!(visible(&xml), expected, "{number}/{format}");
    }
    for (locale, expected) in [
        ("de-DE", "1.234,50"),
        ("fr-FR", "1\u{202f}234,50"),
        ("zh-CN", "1,234.50"),
    ] {
        let json=serde_json::json!({"x":{"type":"number","value":"1234.5","format":"#,##0.00","locale":locale}}).to_string();
        let (xml, _) = fill(
            "<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>",
            &json,
            &FillOptions::default(),
        );
        assert_eq!(visible(&xml), expected);
    }
}

#[test]
fn date_calendar_format_priority_locale_and_legacy_hint() {
    let (xml, _) = fill(
        "<w:p><w:r><w:t>{{x:format=yyyy年M月d日}}</w:t></w:r></w:p>",
        r###"{"x":{"type":"date","value":"2024-02-29","format":"MM/dd/yyyy"}}"###,
        &FillOptions::default(),
    );
    assert_eq!(visible(&xml), "2024年2月29日");
    let (xml, _) = fill(
        "<w:p><w:r><w:t>{{x:format=yyyy'年'M'月'd'日'}}</w:t></w:r></w:p>",
        r###"{"x":"2000-02-29"}"###,
        &FillOptions::default(),
    );
    assert_eq!(visible(&xml), "2000年2月29日");
    let (xml, _) = fill(
        "<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>",
        r###"{"x":{"type":"date","value":"2026-10-29","format":"dddd, MMMM d, yyyy","locale":"en-US"}}"###,
        &FillOptions::default(),
    );
    assert_eq!(visible(&xml), "Thursday, October 29, 2026");
    for date in [
        "1900-02-29",
        "2023-02-29",
        "2026-13-01",
        "2026-04-31",
        "0000-01-01",
        "2026-1-1",
        "2026-10-00",
    ] {
        let values = parse_values_json(
            serde_json::json!({"unused":{"type":"date","value":date}})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        assert!(
            fill_template_values(&doc(""), &values, &FillOptions::default()).is_err(),
            "{date}"
        );
    }
}

#[test]
fn run_document_and_explicit_locales_and_rich_defaults() {
    let mut input =
        parts("<w:p><w:r><w:rPr><w:lang w:val='de-DE'/></w:rPr><w:t>{{x}}</w:t></w:r></w:p>");
    input.insert("word/styles.xml".into(),format!("<w:styles xmlns:w='{W}'><w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val='fr-FR'/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>").into_bytes());
    let values =
        parse_values_json(br###"{"x":{"type":"number","value":"1234.5","format":"#,##0.00"}}"###)
            .unwrap();
    let result = fill_template_values(&archive(&input), &values, &FillOptions::default()).unwrap();
    assert_eq!(
        visible(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),
        "1.234,50"
    );
    let options = FillOptions {
        locale: Some("en-US".into()),
        default_values: values.clone(),
        ..Default::default()
    };
    let result = fill_template_values(&archive(&input), &BTreeMap::new(), &options).unwrap();
    assert_eq!(
        visible(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),
        "1,234.50"
    );
    assert_eq!(
        result.report.filled[0].provenance,
        docx_template::Provenance::Default
    );
    let explicit = parse_values_json(
        br###"{"x":{"type":"number","value":"1234.5","format":"#,##0.00","locale":"fr-FR"}}"###,
    )
    .unwrap();
    let result = fill_template_values(&archive(&input), &explicit, &options).unwrap();
    assert_eq!(
        visible(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),
        "1\u{202f}234,50"
    );
}

#[test]
fn cdata_entities_and_run_splits_preserve_unrelated_lexical_text() {
    let cases = [
        ("<![CDATA[pre {{x}} post]]>", "pre V<&>]]>后 post"),
        ("pre&#32;{{x}}<![CDATA[后]]>", "pre V<&>]]>后后"),
        ("<![CDATA[pre {{]]>x}}&#x20;post", "pre V<&>]]>后 post"),
        (
            "pre {<![CDATA[{x]]>}<![CDATA[} post]]>",
            "pre V<&>]]>后 post",
        ),
        (
            "<![CDATA[pre ]]>{{x}}<![CDATA[ post]]>",
            "pre V<&>]]>后 post",
        ),
    ];
    for (content, expected) in cases {
        let body = format!(
            "<w:p><w:r><w:t>{content}</w:t></w:r><w:r><w:t> untouched&#38; </w:t></w:r></w:p>"
        );
        let (xml, _) = fill(&body, r###"{"x":"V<&>]]>后"}"###, &FillOptions::default());
        assert_eq!(
            visible(&xml),
            format!("{expected} untouched& "),
            "{content}"
        );
        assert!(
            std::str::from_utf8(&xml)
                .unwrap()
                .contains("untouched&#38;")
        );
    }
    let (xml, _) = fill(
        "<w:p><w:r><w:t><![CDATA[前{{]]></w:t></w:r><w:r><w:t>x}}后</w:t></w:r></w:p>",
        r###"{"x":"替换\n下一行"}"###,
        &FillOptions::default(),
    );
    assert_eq!(visible(&xml), "前替换\n下一行后");
}

#[test]
fn text_lines_split_inline_values_preserve_prefix_suffix_properties_and_identity() {
    let body = "<w:p xmlns:w14='http://schemas.microsoft.com/office/word/2010/wordml' w14:paraId='00000001' w14:textId='00000002'><w:pPr><w:pStyle w:val='Body'/><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr><w:r><w:t>前：</w:t></w:r><w:r><w:rPr><w:rFonts w:eastAsia='宋体'/><w:b/></w:rPr><w:t>{{li</w:t></w:r><w:r><w:t>nes}}：后{{tail}}</w:t></w:r></w:p>".to_owned();
    let (xml, report) = fill(
        &body,
        r###"{"lines":{"type":"text_lines","value":["A","B<&>","C"]},"tail":"END"}"###,
        &FillOptions::default(),
    );
    let text = std::str::from_utf8(&xml).unwrap();
    let doc = roxmltree::Document::parse(text).unwrap();
    let paragraphs: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name((W, "p")))
        .collect();
    assert_eq!(paragraphs.len(), 3);
    let visible_p: Vec<String> = paragraphs
        .iter()
        .map(|p| {
            p.descendants()
                .filter(|n| n.has_tag_name((W, "t")))
                .filter_map(|n| n.text())
                .collect()
        })
        .collect();
    assert_eq!(visible_p, ["前：A", "B<&>", "C：后END"]);
    assert_eq!(
        text.matches(
            "<w:pPr><w:pStyle w:val='Body'/><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr>"
        )
        .count(),
        3
    );
    assert_eq!(
        text.matches("<w:rFonts w:eastAsia='宋体'/><w:b/>").count(),
        3
    );
    assert_eq!(
        paragraphs
            .iter()
            .filter(|p| p
                .attribute((
                    "http://schemas.microsoft.com/office/word/2010/wordml",
                    "paraId"
                ))
                .is_some())
            .count(),
        1
    );
    assert!(
        report
            .changes
            .iter()
            .any(|p| p.kind == docx_template::ChangeKind::ParagraphSplit)
    );
}

#[test]
fn invalid_rich_values_formats_and_expansion_fail_before_publication() {
    for json in [
        r###"{"x":{"type":"number","value":"NaN"}}"###,
        r###"{"x":{"type":"number","value":"Infinity"}}"###,
        r###"{"x":{"type":"number","value":"1e1000000"}}"###,
        r###"{"x":{"type":"number","value":"1.2","format":"0.00E+00"}}"###,
        r###"{"x":{"type":"date","value":"2026-10-29","format":"HH:mm"}}"###,
        r###"{"x":{"type":"date","value":"2026-10-29","locale":"unknown"}}"###,
    ] {
        let values = parse_values_json(json.as_bytes()).unwrap();
        assert!(
            fill_template_values(
                &doc("<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>"),
                &values,
                &FillOptions::default()
            )
            .is_err(),
            "{json}"
        );
    }
    let values =
        parse_values_json(br###"{"x":{"type":"text_lines","value":["a","b"]}}"###).unwrap();
    let invalid = doc("<w:p><w:bookmarkStart w:id='1'/><w:r><w:t>{{x}}</w:t></w:r></w:p>");
    assert!(matches!(
        fill_template_values(&invalid, &values, &FillOptions::default()),
        Err(Error::Defects(_))
    ));
    let valid =
        doc("<w:tbl><w:tr><w:tc><w:p><w:r><w:t>{{x}}</w:t></w:r></w:p></w:tc></w:tr></w:tbl>");
    let result = fill_template_values(&valid, &values, &FillOptions::default()).unwrap();
    let xml = unzip(result.bytes.as_ref().unwrap());
    let text = std::str::from_utf8(&xml["word/document.xml"]).unwrap();
    assert_eq!(text.matches("<w:tr>").count(), 1);
    assert_eq!(text.matches("<w:tc>").count(), 1);
    assert_eq!(text.matches("<w:p>").count(), 2);
    let analyzed = analyze_template(&valid, &FillOptions::default()).unwrap();
    assert!(analyzed.defects.is_empty());
}
