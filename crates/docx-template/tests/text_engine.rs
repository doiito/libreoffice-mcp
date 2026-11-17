mod common;
use common::*;
use docx_template::{DefectKind, Error, FillOptions, Provenance, analyze_template, fill_template};
use std::collections::BTreeMap;

fn values() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("name".into(), "客户<&>".into()),
        ("客户.名称".into(), "示例".into()),
        ("x".into(), "X".into()),
    ])
}

#[test]
fn successful_adversarial_cases() {
    // Each case has a distinct producer pattern and a consumer-side visible-text oracle.
    let cases = [
        (
            "single_run",
            "<w:p><w:r><w:t>Hello {{name}}!</w:t></w:r></w:p>",
            "Hello 客户<&>!",
        ),
        (
            "split_braces",
            "<w:p><w:r><w:t>{</w:t></w:r><w:r><w:t>{name}</w:t></w:r><w:r><w:t>}</w:t></w:r></w:p>",
            "客户<&>",
        ),
        (
            "prefix_suffix",
            "<w:p><w:r><w:t>前{{na</w:t></w:r><w:r><w:t>me}}后</w:t></w:r></w:p>",
            "前客户<&>后",
        ),
        (
            "rsid_runs",
            "<w:p><w:r w:rsidR='00000001'><w:t>{{na</w:t></w:r><w:r w:rsidR='00000002'><w:t>me}}</w:t></w:r></w:p>",
            "客户<&>",
        ),
        (
            "cjk_dot",
            "<w:p><w:r><w:t>【{{客户.</w:t></w:r><w:r><w:t>名称}}】</w:t></w:r></w:p>",
            "【示例】",
        ),
        (
            "bidi",
            "<w:p><w:r><w:rPr><w:rtl/></w:rPr><w:t>مرحبا {{name}} שלום</w:t></w:r></w:p>",
            "مرحبا 客户<&> שלום",
        ),
        (
            "adjacent",
            "<w:p><w:r><w:t>{{x}}{{name}}{{x}}</w:t></w:r></w:p>",
            "X客户<&>X",
        ),
        (
            "same_run_twice",
            "<w:p><w:r><w:t>{{x}}|{{x}}</w:t></w:r></w:p>",
            "X|X",
        ),
        (
            "empty_intermediate_run",
            "<w:p><w:r><w:t>{{na</w:t></w:r><w:r><w:t/></w:r><w:r><w:t>me}}</w:t></w:r></w:p>",
            "客户<&>",
        ),
        (
            "split_entities",
            "<w:p><w:r><w:t>&#123;&#123;na</w:t></w:r><w:r><w:t>me&#125;&#125;</w:t></w:r></w:p>",
            "客户<&>",
        ),
        (
            "table_nested",
            "<w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p><w:r><w:t>{{name}}</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl>",
            "客户<&>",
        ),
        (
            "whole_hyperlink",
            "<w:p><w:hyperlink w:anchor='here'><w:r><w:t>{{na</w:t></w:r><w:r><w:t>me}}</w:t></w:r></w:hyperlink></w:p>",
            "客户<&>",
        ),
        (
            "proof_outside",
            "<w:p><w:proofErr w:type='spellStart'/><w:r><w:t>{{name}}</w:t></w:r><w:proofErr w:type='spellEnd'/></w:p>",
            "客户<&>",
        ),
        (
            "bookmark_outside",
            "<w:p><w:bookmarkStart w:id='1' w:name='b'/><w:r><w:t>{{name}}</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
            "客户<&>",
        ),
        (
            "comment_outside",
            "<w:p><w:commentRangeStart w:id='1'/><w:r><w:t>{{name}}</w:t></w:r><w:commentRangeEnd w:id='1'/></w:p>",
            "客户<&>",
        ),
    ];
    for (case, body, expected) in cases {
        let input = doc(body);
        let result = fill_template(&input, &values(), &FillOptions::default())
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        let parts = unzip(result.bytes.as_ref().unwrap());
        assert_eq!(visible(&parts["word/document.xml"]), expected, "{case}");
        assert!(!result.report.filled.is_empty(), "{case}");
    }
}

#[test]
fn structural_refusal_cases() {
    let cases = [
        (
            "cross_hyperlink",
            "<w:p><w:r><w:t>{{na</w:t></w:r><w:hyperlink><w:r><w:t>me}}</w:t></w:r></w:hyperlink></w:p>",
            DefectKind::CrossContainer,
        ),
        (
            "distinct_hyperlinks",
            "<w:p><w:hyperlink><w:r><w:t>{{na</w:t></w:r></w:hyperlink><w:hyperlink><w:r><w:t>me}}</w:t></w:r></w:hyperlink></w:p>",
            DefectKind::CrossContainer,
        ),
        (
            "revision_insert",
            "<w:p><w:ins><w:r><w:t>{{name}}</w:t></w:r></w:ins></w:p>",
            DefectKind::UnacceptedRevision,
        ),
        (
            "revision_delete",
            "<w:p><w:del><w:r><w:t>{{name}}</w:t></w:r></w:del></w:p>",
            DefectKind::UnacceptedRevision,
        ),
        (
            "sdt_rich_text",
            "<w:p><w:sdt><w:sdtPr><w:alias w:val='name'/><w:richText/></w:sdtPr><w:sdtContent><w:r><w:t>Placeholder</w:t></w:r></w:sdtContent></w:sdt></w:p>",
            DefectKind::UnsupportedSdt,
        ),
        (
            "nested_sdt",
            "<w:p><w:sdt><w:sdtContent><w:sdt><w:sdtContent><w:r><w:t>{{name}}</w:t></w:r></w:sdtContent></w:sdt></w:sdtContent></w:sdt></w:p>",
            DefectKind::NestedSdt,
        ),
        (
            "sdt_binding",
            "<w:p><w:sdt><w:sdtPr><w:dataBinding/></w:sdtPr><w:sdtContent><w:r><w:t>{{name}}</w:t></w:r></w:sdtContent></w:sdt></w:p>",
            DefectKind::DataBinding,
        ),
        (
            "omml",
            "<w:p><m:oMath><m:r><m:t>{{name}}</m:t></m:r></m:oMath></w:p>",
            DefectKind::Omml,
        ),
        (
            "alternate",
            "<w:p><mc:AlternateContent><mc:Choice Requires='m'><w:r><w:t>{{name}}</w:t></w:r></mc:Choice></mc:AlternateContent></w:p>",
            DefectKind::AlternateContent,
        ),
        (
            "proof_interleaved",
            "<w:p><w:r><w:t>{{na</w:t></w:r><w:proofErr w:type='spellStart'/><w:r><w:t>me}}</w:t></w:r></w:p>",
            DefectKind::InterleavedMarker,
        ),
        (
            "bookmark_interleaved",
            "<w:p><w:r><w:t>{{na</w:t></w:r><w:bookmarkStart w:id='1'/><w:r><w:t>me}}</w:t></w:r></w:p>",
            DefectKind::InterleavedMarker,
        ),
        (
            "comment_interleaved",
            "<w:p><w:r><w:t>{{na</w:t></w:r><w:commentRangeEnd w:id='1'/><w:r><w:t>me}}</w:t></w:r></w:p>",
            DefectKind::InterleavedMarker,
        ),
        (
            "break_interleaved",
            "<w:p><w:r><w:t>{{na</w:t><w:br/><w:t>me}}</w:t></w:r></w:p>",
            DefectKind::InterleavedMarker,
        ),
        (
            "tab_interleaved",
            "<w:p><w:r><w:t>{{na</w:t><w:tab/><w:t>me}}</w:t></w:r></w:p>",
            DefectKind::InterleavedMarker,
        ),
        (
            "loop",
            "<w:p><w:r><w:t>{{#rows}}{{name}}{{/rows}}</w:t></w:r></w:p>",
            DefectKind::UnsupportedBlock,
        ),
        (
            "unclosed",
            "<w:p><w:r><w:t>{{name</w:t></w:r></w:p>",
            DefectKind::UnclosedTag,
        ),
        (
            "cross_paragraph",
            "<w:p><w:r><w:t>{{na</w:t></w:r></w:p><w:p><w:r><w:t>me}}</w:t></w:r></w:p>",
            DefectKind::UnclosedTag,
        ),
        (
            "invalid_name",
            "<w:p><w:r><w:t>{{bad name}}</w:t></w:r></w:p>",
            DefectKind::InvalidTag,
        ),
    ];
    for (case, body, expected) in cases {
        let input = doc(body);
        let analysis = analyze_template(&input, &FillOptions::default()).unwrap();
        assert!(
            analysis.defects.iter().any(|d| d.kind == expected
                && !d.reason.is_empty()
                && !d.suggestion.is_empty()
                && !d.part.is_empty()
                && d.paragraph_index > 0),
            "{case}: {:?}",
            analysis.defects
        );
        assert!(
            matches!(
                fill_template(&input, &values(), &FillOptions::default()),
                Err(Error::Defects(_))
            ),
            "{case}"
        );
    }
}

#[test]
fn preserves_all_readonly_parts_and_unmodified_xml_bytes() {
    let input = doc(
        "<w:p><w:pPr><w:pStyle w:val='Body'/><w:numPr><w:ilvl w:val='0'/></w:numPr></w:pPr><w:r><w:rPr><w:rFonts w:eastAsia='宋体'/><w:lang w:eastAsia='zh-CN'/><w:b/></w:rPr><w:t>BEFORE&#x20;{{name}}&#32;AFTER</w:t></w:r><w:r><w:t data='&gt;'>untouched &#38; &#x4E2D;</w:t></w:r></w:p>",
    );
    let output = fill_template(&input, &values(), &FillOptions::default()).unwrap();
    let before = unzip(&input);
    let after = unzip(output.bytes.as_ref().unwrap());
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    for (name, bytes) in &before {
        if name != "word/document.xml" {
            assert_eq!(bytes, &after[name], "{name}");
            assert_eq!(
                output.report.readonly_parts_digest[name],
                docx_template::sha256(bytes)
            );
        }
    }
    let modified = String::from_utf8(after["word/document.xml"].clone()).unwrap();
    let original = String::from_utf8(before["word/document.xml"].clone()).unwrap();
    assert_eq!(modified, original.replace("{{name}}", "客户&lt;&amp;&gt;"));
    assert!(output.report.conditional_parts_changed.is_empty());
    assert_eq!(output.report.changes.len(), 1);
}

#[test]
fn namespaces_are_matched_by_uri_and_local_scope_is_preserved() {
    for raw in [
        format!(
            "<q:document xmlns:q='{W}'><q:body><q:p><q:r><q:t>{{{{name}}}}</q:t></q:r></q:p></q:body></q:document>"
        ),
        format!("<document xmlns='{W}'><body><p><r><t>{{{{name}}}}</t></r></p></body></document>"),
        format!(
            "<q:document xmlns:q='{W}'><q:body><q:p><q:r><t xmlns='{W}'>{{{{name}}}}</t></q:r></q:p></q:body></q:document>"
        ),
        format!(
            "<q:document xmlns:q='{W}'><q:body><q:p><q:r><w:t xmlns:w='{W}'>{{{{name}}}}</w:t></q:r></q:p></q:body></q:document>"
        ),
    ] {
        let mut parts = parts("");
        parts.insert("word/document.xml".into(), raw.into_bytes());
        let input = archive(&parts);
        let values = BTreeMap::from([("name".into(), " a\nb\tc ".into())]);
        let output = fill_template(&input, &values, &FillOptions::default()).unwrap();
        let after = unzip(output.bytes.as_ref().unwrap());
        assert_eq!(visible(&after["word/document.xml"]), " a\nb\tc ");
        let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
        assert!(xml.contains("xml:space=\"preserve\""));
    }
}

#[test]
fn all_core_parts_and_exact_whitelist() {
    let mut parts = parts("<w:p><w:r><w:t>{{x}}</w:t></w:r></w:p>");
    let core = [
        "word/header1.xml",
        "word/header10.xml",
        "word/footer2.xml",
        "word/footnotes.xml",
        "word/endnotes.xml",
        "word/comments.xml",
    ];
    for name in core {
        parts.insert(
            name.into(),
            format!("<w:root xmlns:w='{W}'><w:p><w:r><w:t>{{{{x}}}}</w:t></w:r></w:p></w:root>")
                .into_bytes(),
        );
    }
    for name in ["word/headerEvil.xml", "customXml/header1.xml"] {
        parts.insert(name.into(), b"<text>{{x}}</text>".to_vec());
    }
    let output = fill_template(&archive(&parts), &values(), &FillOptions::default()).unwrap();
    let after = unzip(output.bytes.as_ref().unwrap());
    assert_eq!(output.report.filled.len(), 7);
    for name in core {
        assert_eq!(visible(&after[name]), "X");
    }
    assert_eq!(after["word/headerEvil.xml"], parts["word/headerEvil.xml"]);
    assert_eq!(
        after["customXml/header1.xml"],
        parts["customXml/header1.xml"]
    );
}

#[test]
fn missing_defaults_user_priority_and_dry_run() {
    let input = doc("<w:p><w:r><w:t>{{x}} {{name}} {{missing}}</w:t></w:r></w:p>");
    let options = FillOptions {
        default_values: BTreeMap::from([
            ("x".into(), "defaultX".into()),
            ("name".into(), "defaultName".into()),
        ]),
        ..Default::default()
    };
    let output = fill_template(
        &input,
        &BTreeMap::from([("x".into(), "explicitX".into())]),
        &options,
    )
    .unwrap();
    assert_eq!(
        visible(&unzip(output.bytes.as_ref().unwrap())["word/document.xml"]),
        "explicitX defaultName {{missing}}"
    );
    assert_eq!(output.report.provenance_summary[&Provenance::User], 1);
    assert_eq!(output.report.provenance_summary[&Provenance::Default], 1);
    assert_eq!(output.report.unfilled[0].tag, "missing");
    let dry_run = fill_template(
        &input,
        &values(),
        &FillOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(dry_run.bytes.is_none());
    assert!(dry_run.report.dry_run);
}

#[test]
fn field_and_deleted_text_are_not_template_text() {
    let input = doc(
        "<w:p><w:r><w:instrText> MERGEFIELD {{name}} </w:instrText><w:delText>{{x}}</w:delText><w:t>{{name}}</w:t></w:r></w:p>",
    );
    let result = fill_template(&input, &values(), &FillOptions::default()).unwrap();
    let after = unzip(result.bytes.as_ref().unwrap());
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert!(xml.contains("MERGEFIELD {{name}}"));
    assert!(xml.contains("<w:delText>{{x}}</w:delText>"));
    assert_eq!(result.report.filled.len(), 1);
    assert_eq!(
        result
            .report
            .warnings
            .iter()
            .filter(|w| w.code == "FIELD_OR_DELETED_TEXT")
            .count(),
        2
    );
}

#[test]
fn custom_delimiters_empty_value_and_space_attribute() {
    for (open, close) in [("${", "}"), ("{%", "%}"), ("【【", "】】")] {
        let input = doc(&format!(
            "<w:p><w:r><w:t xml:space='default'>{open}name{close}</w:t></w:r></w:p>"
        ));
        let options = FillOptions {
            open_delimiter: open.into(),
            close_delimiter: close.into(),
            ..Default::default()
        };
        let filled = fill_template(
            &input,
            &BTreeMap::from([("name".into(), "  值  ".into())]),
            &options,
        )
        .unwrap();
        let output = unzip(filled.bytes.as_ref().unwrap());
        assert_eq!(visible(&output["word/document.xml"]), "  值  ");
        assert!(
            std::str::from_utf8(&output["word/document.xml"])
                .unwrap()
                .contains("xml:space='preserve'")
        );
        let empty = fill_template(
            &input,
            &BTreeMap::from([("name".into(), String::new())]),
            &options,
        )
        .unwrap();
        assert_eq!(
            visible(&unzip(empty.bytes.as_ref().unwrap())["word/document.xml"]),
            ""
        );
    }
    let options = FillOptions {
        open_delimiter: "}".into(),
        close_delimiter: "}}".into(),
        ..Default::default()
    };
    assert!(matches!(
        analyze_template(&doc(""), &options),
        Err(Error::Config(_))
    ));
}

#[test]
fn strict_and_foreign_namespaces_do_not_bypass_detection() {
    let input = doc(
        "<w:p><f:r xmlns:f='urn:fake'><f:t>{{name}}</f:t></f:r><w:r><w:t>{{x}}</w:t></w:r></w:p>",
    );
    let result = fill_template(&input, &values(), &FillOptions::default()).unwrap();
    assert_eq!(result.report.filled.len(), 1);
    let mut parts = parts("");
    parts.insert("word/document.xml".into(), b"<document xmlns='http://purl.oclc.org/ooxml/wordprocessingml/main'><body><p/></body></document>".to_vec());
    let analysis = analyze_template(&archive(&parts), &FillOptions::default()).unwrap();
    assert!(
        analysis
            .defects
            .iter()
            .any(|d| d.kind == DefectKind::StrictOoxml)
    );
}

#[test]
fn invalid_value_is_atomic_and_no_op_preserves_all_part_bytes() {
    let input = doc("<w:p><w:r><w:t>{{name}}</w:t></w:r></w:p>");
    assert!(matches!(
        fill_template(
            &input,
            &BTreeMap::from([("name".into(), "bad\0value".into())]),
            &FillOptions::default()
        ),
        Err(Error::Value(_))
    ));
    let output = fill_template(&input, &BTreeMap::new(), &FillOptions::default()).unwrap();
    assert_eq!(unzip(&input), unzip(output.bytes.as_ref().unwrap()));
    assert!(output.report.changes.is_empty());
}

#[test]
fn source_normalization_and_non_text_run_barriers() {
    let input = doc("<w:p><w:r><w:t>Before\r\n{{x}}&#13;After</w:t></w:r></w:p>");
    let result = fill_template(&input, &values(), &FillOptions::default()).unwrap();
    let output = unzip(result.bytes.as_ref().unwrap());
    let text = std::str::from_utf8(&output["word/document.xml"]).unwrap();
    assert!(text.contains("Before\r\nX&#13;After"));
    for marker in [
        "<w:cr/>",
        "<w:sym w:char='0041'/>",
        "<w:noBreakHyphen/>",
        "<w:softHyphen/>",
        "<f:text xmlns:f='urn:foreign'>gap</f:text>",
    ] {
        let input = doc(&format!(
            "<w:p><w:r><w:t>{{{{na</w:t>{marker}<w:t>me}}}}</w:t></w:r></w:p>"
        ));
        let result = analyze_template(&input, &FillOptions::default()).unwrap();
        assert!(
            result
                .defects
                .iter()
                .any(|d| d.kind == DefectKind::InterleavedMarker),
            "{marker}"
        );
    }
    let split_math =
        doc("<w:p><m:oMath><m:r><m:t>{</m:t></m:r><m:r><m:t>{name}}</m:t></m:r></m:oMath></w:p>");
    assert!(
        analyze_template(&split_math, &FillOptions::default())
            .unwrap()
            .defects
            .iter()
            .any(|d| d.kind == DefectKind::Omml)
    );
}

#[test]
fn output_growth_is_bounded_before_repeated_value_allocation() {
    let input = doc("<w:p><w:r><w:t>{{name}}{{name}}{{name}}</w:t></w:r></w:p>");
    let options = FillOptions {
        limits: docx_template::Limits {
            max_part_bytes: 1024,
            ..Default::default()
        },
        ..Default::default()
    };
    let values = BTreeMap::from([("name".into(), "&".repeat(512))]);
    assert!(matches!(
        fill_template(&input, &values, &options),
        Err(Error::Security {
            code: "OUTPUT_SIZE",
            ..
        })
    ));
}
