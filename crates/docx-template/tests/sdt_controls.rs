mod common;
use common::*;
use docx_template::{
    DefectKind, Error, FillOptions, SdtKind, TagKind, TemplateValue, analyze_template,
    fill_template_values, parse_values_json,
};
use std::collections::BTreeMap;
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

#[test]
fn date_language_matches_saved_control_state_and_duplicate_properties_are_refused() {
    for (lid, expected, language) in [
        ("<w:lid w:val='en-US'/>", "October 29, 2026", "en-US"),
        ("", "octobre 29, 2026", "fr-FR"),
    ] {
        let kind = format!("<w:date><w:dateFormat w:val='MMMM d, yyyy'/>{lid}</w:date>");
        let body = format!(
            "<w:p>{}</w:p>",
            control(Some("x"), &kind, "<w:r><w:t>old</w:t></w:r>")
        );
        let (after, _) = process(
            &body,
            r#"{"x":{"type":"date","value":"2026-10-29","locale":"fr-FR"}}"#,
        );
        assert_eq!(visible(&after["word/document.xml"]), expected);
        let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
        let d = roxmltree::Document::parse(xml).unwrap();
        assert_eq!(
            d.descendants()
                .find(|n| n.has_tag_name((W, "lid")))
                .unwrap()
                .attribute((W, "val")),
            Some(language)
        );
    }
    for property in [
        "<w:dateFormat/>",
        "<w:dateFormat w:val='yyyy'/><w:dateFormat w:val='yyyy'/>",
        "<w:lid/>",
    ] {
        let body = format!(
            "<w:p>{}</w:p>",
            control(
                Some("x"),
                &format!("<w:date>{property}</w:date>"),
                "<w:r><w:t>old</w:t></w:r>"
            )
        );
        assert!(
            !analyze_template(&doc(&body), &FillOptions::default())
                .unwrap()
                .defects
                .is_empty()
        );
    }
}

#[test]
fn untagged_rich_content_is_preserved_and_invalid_control_positions_are_rejected() {
    let rich = control(
        None,
        "<w:richText/>",
        "<w:r><w:rPr><w:b/></w:rPr><w:t>formatted</w:t></w:r><w:r><w:t>document</w:t></w:r>",
    );
    let input = doc(&format!(
        "<w:p>{rich}</w:p><w:p><w:r><w:t>{{{{x}}}}</w:t></w:r></w:p>"
    ));
    let values = BTreeMap::from([("x".into(), TemplateValue::Text("filled".into()))]);
    let result = fill_template_values(&input, &values, &FillOptions::default()).unwrap();
    let output = unzip(result.bytes.as_ref().unwrap());
    assert!(
        std::str::from_utf8(&output["word/document.xml"])
            .unwrap()
            .contains(&rich)
    );
    for body in [
        format!(
            "<w:p>{}</w:p>",
            control(
                Some("x"),
                "<w:text/>",
                "<w:p><w:r><w:t>bad</w:t></w:r></w:p>"
            )
        ),
        control(Some("x"), "<w:text/>", "<w:r><w:t>bad</w:t></w:r>"),
        format!(
            "<w:tbl><w:tr>{}</w:tr></w:tbl>",
            control(Some("x"), "<w:text/>", "<w:tc/>")
        ),
        format!(
            "<w:p><w:r>{}</w:r></w:p>",
            control(Some("x"), "<w:text/>", "<w:r><w:t>bad</w:t></w:r>")
        ),
    ] {
        assert!(
            !analyze_template(&doc(&body), &FillOptions::default())
                .unwrap()
                .defects
                .is_empty()
        );
    }
}

#[test]
fn anonymous_plain_control_also_enforces_its_soft_break_policy() {
    let body = format!(
        "<w:p>{}</w:p>",
        control(None, "<w:text/>", "<w:r><w:t>{{x}}</w:t></w:r>")
    );
    let input = doc(&body);
    let newline = BTreeMap::from([("x".into(), TemplateValue::Text("not\nallowed".into()))]);
    assert!(fill_template_values(&input, &newline, &FillOptions::default()).is_err());
    let input = doc(&body.replace("<w:text/>", "<w:text w:multiLine='1'/>"));
    let result = fill_template_values(&input, &newline, &FillOptions::default()).unwrap();
    assert_eq!(
        visible(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),
        "not\nallowed"
    );
}
fn control(name: Option<&str>, kind: &str, content: &str) -> String {
    let alias = name
        .map(|n| format!("<w:alias w:val='{n}'/>"))
        .unwrap_or_default();
    format!(
        "<w:sdt><w:sdtPr>{alias}<w:id w:val='17'/><w:lock w:val='sdtLocked'/><w:placeholder><w:docPart w:val='DefaultPlaceholder'/></w:placeholder><w:showingPlcHdr/>{kind}</w:sdtPr><w:sdtContent>{content}</w:sdtContent></w:sdt>"
    )
}
fn process(body: &str, json: &str) -> (BTreeMap<String, Vec<u8>>, docx_template::FillReport) {
    let input = doc(body);
    let values = parse_values_json(json.as_bytes()).unwrap();
    let result = fill_template_values(&input, &values, &FillOptions::default()).unwrap();
    let before = unzip(&input);
    let after = unzip(result.bytes.as_ref().unwrap());
    for (name, bytes) in &before {
        if name != "word/document.xml" {
            assert_eq!(&after[name], bytes, "{name}");
        }
    }
    (after, result.report)
}
fn plain(content: &str) -> String {
    format!("<w:p>{}</w:p>", control(Some("x"), "<w:text/>", content))
}

#[test]
fn plain_text_metadata_style_and_placeholder_state() {
    let body = plain(
        "<w:r><w:rPr><w:i/><w:rFonts w:eastAsia='宋体'/></w:rPr><w:t>[Type here]</w:t></w:r>",
    );
    let input = doc(&body);
    let analysis = analyze_template(&input, &FillOptions::default()).unwrap();
    assert!(analysis.defects.is_empty());
    assert_eq!(analysis.tags.len(), 1);
    assert_eq!(analysis.tags[0].kind, TagKind::Sdt);
    assert_eq!(
        analysis.tags[0].sdt.as_ref().unwrap().kind,
        SdtKind::PlainText
    );
    let (after, report) = process(&body, r#"{"x":"客户 <&>"}"#);
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert_eq!(visible(&after["word/document.xml"]), "客户 <&>");
    assert!(!xml.contains("showingPlcHdr"));
    for raw in [
        "<w:alias w:val='x'/>",
        "<w:id w:val='17'/>",
        "<w:lock w:val='sdtLocked'/>",
        "<w:placeholder><w:docPart w:val='DefaultPlaceholder'/></w:placeholder>",
        "<w:rPr><w:i/><w:rFonts w:eastAsia='宋体'/></w:rPr>",
    ] {
        assert!(xml.contains(raw), "{raw}");
    }
    assert_eq!(report.filled[0].kind, TagKind::Sdt);
    assert!(
        report
            .changes
            .iter()
            .any(|c| c.kind == docx_template::ChangeKind::SdtState)
    );
}

#[test]
fn multiline_is_soft_breaks_and_singleline_rejects_invalid_value_atomically() {
    let body = format!(
        "<w:p>{}</w:p>",
        control(
            Some("x"),
            "<w:text w:multiLine='true'/>",
            "<w:r><w:t>old</w:t><w:br/><w:t>tail</w:t></w:r>"
        )
    );
    let (after, _) = process(&body, r#"{"x":"a\nb\tc"}"#);
    assert_eq!(visible(&after["word/document.xml"]), "a\nb\tc");
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    let d = roxmltree::Document::parse(xml).unwrap();
    assert_eq!(
        d.descendants().filter(|n| n.has_tag_name((W, "p"))).count(),
        1
    );
    let input = doc(&plain("<w:r><w:t>old</w:t></w:r>"));
    for json in [
        r#"{"x":"a\nb"}"#,
        r#"{"x":{"type":"text_lines","value":["a","b"]}}"#,
    ] {
        let values = parse_values_json(json.as_bytes()).unwrap();
        assert!(fill_template_values(&input, &values, &FillOptions::default()).is_err());
    }
}

#[test]
fn dropdown_and_combobox_keep_choices_and_update_last_value() {
    let list = "<w:dropDownList w:lastValue='old'><w:listItem w:value='once' w:displayText='一次付款'/><w:listItem w:value='parts' w:displayText='分期付款'/></w:dropDownList>";
    let body = format!(
        "<w:p>{}</w:p>",
        control(Some("x"), list, "<w:r><w:t>old</w:t></w:r>")
    );
    let (after, _) = process(&body, r#"{"x":{"type":"choice","value":"parts"}}"#);
    assert_eq!(visible(&after["word/document.xml"]), "分期付款");
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert!(xml.contains("w:lastValue='parts'"));
    assert!(xml.contains("<w:listItem w:value='once' w:displayText='一次付款'/><w:listItem w:value='parts' w:displayText='分期付款'/>"));
    let bad = BTreeMap::from([("x".into(), TemplateValue::Choice("分期付款".into()))]);
    assert!(matches!(
        fill_template_values(&doc(&body), &bad, &FillOptions::default()),
        Err(Error::Value(_))
    ));
    let body = body.replace("dropDownList", "comboBox");
    let (after, _) = process(&body, r#"{"x":"Other <&>"}"#);
    assert_eq!(visible(&after["word/document.xml"]), "Other <&>");
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    let d = roxmltree::Document::parse(xml).unwrap();
    assert_eq!(
        d.descendants()
            .find(|n| n.has_tag_name((W, "comboBox")))
            .unwrap()
            .attribute((W, "lastValue")),
        Some("Other <&>")
    );
}

#[test]
fn date_state_control_format_and_default_format_creation() {
    let kind = "<w:date w:fullDate='2000-01-01T00:00:00Z'><w:dateFormat w:val='yyyy年M月d日'/><w:lid w:val='zh-CN'/><w:calendar w:val='gregorian'/></w:date>";
    let body = control(
        Some("x"),
        kind,
        "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>old</w:t></w:r></w:p>",
    );
    let (after, _) = process(
        &body,
        r#"{"x":{"type":"date","value":"2024-02-29","format":"MM/dd/yyyy"}}"#,
    );
    assert_eq!(visible(&after["word/document.xml"]), "2024年2月29日");
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert!(xml.contains("w:fullDate='2024-02-29T00:00:00Z'"));
    assert!(xml.contains("<w:dateFormat w:val='yyyy年M月d日'/>"));
    for kind in [
        "<w:date/>",
        "<w:date><w:lid w:val='en-US'/><w:calendar w:val='gregorian'/></w:date>",
    ] {
        let body = format!(
            "<w:p>{}</w:p>",
            control(Some("x"), kind, "<w:r><w:t/></w:r>")
        );
        let (after, _) = process(
            &body,
            r#"{"x":{"type":"date","value":"2000-02-29","format":"dd/MM/yyyy"}}"#,
        );
        let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
        let d = roxmltree::Document::parse(xml).unwrap();
        let date = d
            .descendants()
            .find(|n| n.has_tag_name((W, "date")))
            .unwrap();
        assert_eq!(
            date.attribute((W, "fullDate")),
            Some("2000-02-29T00:00:00Z")
        );
        assert_eq!(
            date.children()
                .find(|n| n.has_tag_name((W, "dateFormat")))
                .unwrap()
                .attribute((W, "val")),
            Some("dd/MM/yyyy")
        );
        assert_eq!(visible(&after["word/document.xml"]), "29/02/2000");
    }
}

#[test]
fn checkbox_state_glyph_font_and_unrelated_run_properties_stay_consistent() {
    let kind = format!(
        "<c:checkbox xmlns:c='{W14}'><c:checked c:val='0'/><c:checkedState c:val='2713' c:font='Test Checked'/><c:uncheckedState c:val='25A1' c:font='Test Empty'/></c:checkbox>"
    );
    let body = format!(
        "<w:p>{}</w:p>",
        control(
            Some("x"),
            &kind,
            "<w:r><w:rPr><w:rStyle w:val='Emphasis'/><w:rFonts w:ascii='Old' w:eastAsia='Old'/><w:b/><w:lang w:val='en-US'/></w:rPr><w:t>□</w:t></w:r>"
        )
    );
    for (checked, glyph, font) in [(true, "✓", "Test Checked"), (false, "□", "Test Empty")] {
        let json = serde_json::json!({"x":{"type":"bool","value":checked}}).to_string();
        let (after, _) = process(&body, &json);
        let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
        let d = roxmltree::Document::parse(xml).unwrap();
        assert_eq!(visible(&after["word/document.xml"]), glyph);
        assert_eq!(
            d.descendants()
                .find(|n| n.has_tag_name((W14, "checked")))
                .unwrap()
                .attribute((W14, "val")),
            Some(if checked { "1" } else { "0" })
        );
        let fonts = d
            .descendants()
            .find(|n| n.has_tag_name((W, "rFonts")))
            .unwrap();
        for attr in ["ascii", "hAnsi", "eastAsia", "cs"] {
            assert_eq!(fonts.attribute((W, attr)), Some(font));
        }
        assert!(xml.contains("<w:rStyle w:val='Emphasis'/>"));
        assert!(xml.contains("<w:b/><w:lang w:val='en-US'/>"));
        assert!(xml.contains("<c:checkedState c:val='2713' c:font='Test Checked'/><c:uncheckedState c:val='25A1' c:font='Test Empty'/>"));
    }
}

#[test]
fn checkbox_missing_state_and_empty_runs_receive_valid_defaults() {
    for run in [
        "<w:r/>",
        "<w:r><w:rPr/></w:r>",
        "<w:r><w:rPr><w:rStyle w:val='A'/><w:b/></w:rPr><w:t/></w:r>",
    ] {
        let body = format!(
            "<w:p>{}</w:p>",
            control(Some("x"), &format!("<c:checkbox xmlns:c='{W14}'/>"), run)
        );
        let (after, _) = process(&body, r#"{"x":{"type":"bool","value":true}}"#);
        let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
        let d = roxmltree::Document::parse(xml).unwrap();
        assert_eq!(visible(&after["word/document.xml"]), "☒");
        assert_eq!(
            d.descendants()
                .find(|n| n.has_tag_name((W14, "checked")))
                .unwrap()
                .attribute((W14, "val")),
            Some("1")
        );
        assert_eq!(
            d.descendants()
                .find(|n| n.has_tag_name((W, "rFonts")))
                .unwrap()
                .attribute((W, "ascii")),
            Some("MS Gothic")
        );
        let r = d.descendants().find(|n| n.has_tag_name((W, "r"))).unwrap();
        assert!(
            r.children()
                .find(|n| n.is_element())
                .unwrap()
                .has_tag_name((W, "rPr"))
        );
    }
}

#[test]
fn empty_inline_and_block_content_and_local_property_namespaces() {
    for body in [
        format!("<w:p>{}</w:p>", control(Some("x"), "<w:text/>", "")),
        control(Some("x"), "<w:text/>", ""),
        control(
            Some("x"),
            "<w:text/>",
            "<w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr></w:p>",
        ),
    ] {
        let body = body.replace("<w:sdtContent></w:sdtContent>", "<w:sdtContent/>");
        let (after, _) = process(&body, r#"{"x":"filled"}"#);
        assert_eq!(visible(&after["word/document.xml"]), "filled");
    }
    let body = format!(
        "<w:p><w:sdt><w:sdtPr xmlns:q='{W}'><q:tag q:val='x'/><q:text/><q:rPr><q:b/></q:rPr></w:sdtPr><w:sdtContent/></w:sdt></w:p>"
    );
    let (after, _) = process(&body, r#"{"x":"styled"}"#);
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    let d = roxmltree::Document::parse(xml).unwrap();
    let r = d.descendants().find(|n| n.has_tag_name((W, "r"))).unwrap();
    assert!(r.descendants().any(|n| n.has_tag_name((W, "b"))));
    assert_eq!(visible(&after["word/document.xml"]), "styled");
}

#[test]
fn missing_values_dry_run_and_native_text_conflicts() {
    let body = plain("<w:r><w:t>keep</w:t></w:r>");
    let input = doc(&body);
    let result = fill_template_values(&input, &BTreeMap::new(), &FillOptions::default()).unwrap();
    assert_eq!(unzip(&input), unzip(result.bytes.as_ref().unwrap()));
    assert_eq!(result.report.unfilled[0].tag, "x");
    let values = BTreeMap::from([("x".into(), TemplateValue::Text("new".into()))]);
    let result = fill_template_values(
        &input,
        &values,
        &FillOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(result.bytes.is_none());
    assert_eq!(result.report.filled.len(), 1);
    let conflict = doc(&plain("<w:r><w:t>{{x}}</w:t></w:r>"));
    assert!(
        analyze_template(&conflict, &FillOptions::default())
            .unwrap()
            .defects
            .iter()
            .any(|d| d.kind == DefectKind::ConflictingTags)
    );
    let unnamed = doc(&format!(
        "<w:p>{}</w:p>",
        control(None, "<w:text/>", "<w:r><w:t>{{x}}</w:t></w:r>")
    ));
    let result = fill_template_values(&unnamed, &values, &FillOptions::default()).unwrap();
    assert_eq!(
        visible(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),
        "new"
    );
}

#[test]
fn named_controls_in_headers_footnotes_and_alternative_prefixes() {
    let mut input = parts("");
    for part in [
        "word/header1.xml",
        "word/footer2.xml",
        "word/footnotes.xml",
        "word/endnotes.xml",
        "word/comments.xml",
    ] {
        input.insert(
            part.into(),
            format!(
                "<q:root xmlns:q='{W}'><q:p>{}</q:p></q:root>",
                control(Some("x"), "<w:text/>", "<w:r><w:t>old</w:t></w:r>").replace("w:", "q:")
            )
            .into_bytes(),
        );
    }
    let result = fill_template_values(
        &archive(&input),
        &BTreeMap::from([("x".into(), TemplateValue::Text("每处".into()))]),
        &FillOptions::default(),
    )
    .unwrap();
    let output = unzip(result.bytes.as_ref().unwrap());
    assert_eq!(result.report.filled.len(), 5);
    for (name, bytes) in output {
        if name != "word/document.xml"
            && docx_template::classify_part(&name) == docx_template::PartClass::Core
        {
            assert_eq!(visible(&bytes), "每处");
        }
    }
}

#[test]
fn control_shape_and_semantics_are_rejected_before_filling() {
    let cases = [
        (
            "<w:text/>",
            "<w:r><w:t>a</w:t></w:r><w:r><w:t>b</w:t></w:r>",
        ),
        ("<w:text/><w:date/>", "<w:r><w:t>x</w:t></w:r>"),
        ("<w:richText/>", "<w:r><w:t>x</w:t></w:r>"),
        ("<w:dropDownList/>", "<w:r><w:t>x</w:t></w:r>"),
        (
            "<w:dropDownList><w:listItem w:value='a'/><w:listItem w:value='a'/></w:dropDownList>",
            "<w:r><w:t>x</w:t></w:r>",
        ),
        (
            "<w:date><w:calendar w:val='hijri'/></w:date>",
            "<w:r><w:t>x</w:t></w:r>",
        ),
        (
            "<w:date><w:dateFormat w:val='HH:mm'/></w:date>",
            "<w:r><w:t>x</w:t></w:r>",
        ),
        (
            "<w:text/>",
            "<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>",
        ),
    ];
    for (kind, content) in cases {
        let input = doc(&format!("<w:p>{}</w:p>", control(Some("x"), kind, content)));
        let a = analyze_template(&input, &FillOptions::default()).unwrap();
        assert!(!a.defects.is_empty(), "{kind}/{content}");
        assert!(
            a.defects
                .iter()
                .all(|d| !d.suggestion.is_empty() && d.paragraph_index > 0)
        );
        assert!(fill_template_values(&input, &BTreeMap::new(), &FillOptions::default()).is_err());
    }
    let input = doc(&format!(
        "<w:p>{}</w:p>",
        control(
            Some("x"),
            &format!("<c:checkbox xmlns:c='{W14}'><c:checkedState c:val='D800'/></c:checkbox>"),
            "<w:r><w:t>old</w:t></w:r>"
        )
    ));
    assert!(
        !analyze_template(&input, &FillOptions::default())
            .unwrap()
            .defects
            .is_empty()
    );
}
