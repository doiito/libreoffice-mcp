mod common;
use common::*;
use docx_template::{
    Error, Limits, bookmarks, document,
    document_edit::{self, InlineFormat, TextEdit, TextTarget},
    sha256,
};

fn request(
    start: usize,
    end: usize,
    expected: &str,
    replacement: &str,
    format: serde_json::Value,
) -> TextEdit {
    let mut v = serde_json::json!({"target":{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":start,"end_byte":end},"expected_text":expected,"replacement":replacement});
    if !format.is_null() {
        v["format"] = format;
    }
    serde_json::from_value(v).unwrap()
}
fn apply(input: &[u8], edits: &[TextEdit]) -> document_edit::EditOutput {
    document_edit::edit(input, &sha256(input), edits, &Limits::default()).unwrap()
}
fn logical(node: roxmltree::Node<'_, '_>) -> String {
    let mut out = String::new();
    for n in node
        .descendants()
        .filter(|n| n.tag_name().namespace() == Some(W))
    {
        match n.tag_name().name() {
            "t" => out.push_str(n.text().unwrap_or("")),
            "br" | "cr" => out.push('\n'),
            "tab" if n.parent().is_some_and(|p| p.has_tag_name((W, "r"))) => out.push('\t'),
            "noBreakHyphen" => out.push('\u{2011}'),
            "softHyphen" => out.push('\u{ad}'),
            _ => (),
        }
    }
    out
}
fn text(input: &[u8]) -> String {
    document::extract(input, &Limits::default())
        .unwrap()
        .bytes
        .split(|b| *b == b'\n')
        .filter(|v| !v.is_empty())
        .map(|row| {
            serde_json::from_slice::<document::TextRecord>(row)
                .unwrap()
                .text
        })
        .collect()
}

#[test]
fn formatting_is_local_inherits_unmentioned_properties_and_removes_theme_overrides() {
    let old_pr = "<w:rPr><w:rStyle w:val='Body'/><w:rFonts w:asciiTheme='minorHAnsi' w:hAnsiTheme='minorHAnsi' w:eastAsiaTheme='minorEastAsia' w:cstheme='minorBidi' w:hint='eastAsia'/><w:b/><w:i w:val='0'/><w:u w:val='double'/><w:strike/><w:dstrike/><w:color w:val='000000' w:themeColor='accent1' w:themeTint='99' w:themeShade='22'/><w:sz w:val='18'/><w:szCs w:val='20'/><w:lang w:val='en-US'/><w:spacing w:val='10'/></w:rPr>";
    let ppr = "<w:pPr><w:pStyle w:val='Body'/><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr>";
    let input = doc(&format!(
        "<w:p>{ppr}<w:r w:rsidR='00000001'>{old_pr}<w:t>前abc后</w:t></w:r></w:p>"
    ));
    let format = serde_json::json!({"bold":false,"italic":true,"underline":false,"strike":false,"half_points":28,"font":"思源黑体","color":"12ab34","language":"zh-CN"});
    let replacement = "新<&>🙂\t段\n末";
    let result = apply(&input, &[request(3, 6, "abc", replacement, format)]);
    let original = unzip(&input);
    let parts = unzip(&result.bytes);
    for (name, data) in original {
        if name != "word/document.xml" {
            assert_eq!(parts[&name], data, "{name}");
        }
    }
    let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    let parsed = roxmltree::Document::parse(xml).unwrap();
    let runs: Vec<_> = parsed
        .descendants()
        .filter(|n| n.has_tag_name((W, "r")) && !logical(*n).is_empty())
        .collect();
    assert_eq!(
        runs.iter().map(|n| logical(*n)).collect::<Vec<_>>(),
        ["前", replacement, "后"]
    );
    for run in [runs[0], runs[2]] {
        let pr = run.children().find(|n| n.has_tag_name((W, "rPr"))).unwrap();
        assert_eq!(&xml[pr.range()], old_pr);
    }
    let pr = runs[1]
        .children()
        .find(|n| n.has_tag_name((W, "rPr")))
        .unwrap();
    for (name, value) in [
        ("b", "0"),
        ("bCs", "0"),
        ("i", "1"),
        ("iCs", "1"),
        ("u", "none"),
        ("strike", "0"),
        ("dstrike", "0"),
        ("sz", "28"),
        ("szCs", "28"),
        ("color", "12AB34"),
        ("rStyle", "Body"),
        ("spacing", "10"),
    ] {
        assert_eq!(
            pr.children()
                .find(|n| n.has_tag_name((W, name)))
                .unwrap()
                .attribute((W, "val")),
            Some(value),
            "{name}"
        );
    }
    let fonts = pr
        .children()
        .find(|n| n.has_tag_name((W, "rFonts")))
        .unwrap();
    for name in ["ascii", "hAnsi", "eastAsia", "cs"] {
        assert_eq!(fonts.attribute((W, name)), Some("思源黑体"));
    }
    for name in ["asciiTheme", "hAnsiTheme", "eastAsiaTheme", "cstheme"] {
        assert!(fonts.attribute((W, name)).is_none());
    }
    let color = pr
        .children()
        .find(|n| n.has_tag_name((W, "color")))
        .unwrap();
    for name in ["themeColor", "themeTint", "themeShade"] {
        assert!(color.attribute((W, name)).is_none());
    }
    let lang = pr.children().find(|n| n.has_tag_name((W, "lang"))).unwrap();
    for name in ["val", "eastAsia", "bidi"] {
        assert_eq!(lang.attribute((W, name)), Some("zh-CN"));
    }
    assert!(xml.contains(ppr));
    assert_eq!(text(&result.bytes), format!("前{replacement}后"));
    assert_eq!(result.report.schema_version, 2);
    assert!(result.report.edits[0].format_sha256.is_some());
    assert_eq!(
        result.report.edits[0].rendered_sha256.as_deref(),
        Some(sha256(replacement.as_bytes()).as_str())
    );
}

#[test]
fn every_soft_control_can_anchor_replacement_and_the_result_can_be_edited_again() {
    for (control, visible) in [
        ("<w:tab/>", "\t"),
        ("<w:br/>", "\n"),
        ("<w:br w:type='textWrapping'/>", "\n"),
        ("<w:cr/>", "\n"),
        ("<w:noBreakHyphen/>", "\u{2011}"),
        ("<w:softHyphen/>", "\u{ad}"),
    ] {
        for format in [serde_json::Value::Null, serde_json::json!({"bold":true})] {
            let input = doc(&format!(
                "<w:p><w:r><w:rPr><w:i/></w:rPr>{control}</w:r></w:p>"
            ));
            let result = apply(
                &input,
                &[request(0, visible.len(), visible, "X\r\nY\tZ", format)],
            );
            assert_eq!(text(&result.bytes), "X\nY\tZ");
            let again = apply(
                &result.bytes,
                &[request(0, 5, "X\nY\tZ", "done", serde_json::Value::Null)],
            );
            assert_eq!(text(&again.bytes), "done");
        }
    }
}

#[test]
fn formatted_insertions_at_both_sides_of_a_unicode_control_preserve_the_control() {
    let input =
        doc("<w:p><w:r><w:rPr><w:color w:val='FF0000'/></w:rPr><w:softHyphen/></w:r></w:p>");
    let result = apply(
        &input,
        &[
            request(0, 0, "", "start", serde_json::json!({"bold":false})),
            request(2, 2, "", "end", serde_json::json!({"italic":true})),
        ],
    );
    assert_eq!(text(&result.bytes), "start\u{ad}end");
    let parts = unzip(&result.bytes);
    let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    let parsed = roxmltree::Document::parse(xml).unwrap();
    assert_eq!(
        parsed
            .descendants()
            .filter(|n| n.has_tag_name((W, "softHyphen")))
            .count(),
        1
    );
}

#[test]
fn mixed_batch_uses_original_coordinates_and_keeps_each_format_local() {
    let input = doc("<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>abcdefg</w:t></w:r></w:p>");
    let edits = [
        request(5, 6, "f", "Z", serde_json::Value::Null),
        request(0, 1, "a", "X", serde_json::json!({"bold":false})),
        request(2, 4, "cd", "YY", serde_json::json!({"italic":true})),
    ];
    let out = apply(&input, &edits);
    assert_eq!(text(&out.bytes), "XbYYeZg");
    assert_eq!(
        out.report.edits.iter().map(|e| e.index).collect::<Vec<_>>(),
        [0, 1, 2]
    );
}

#[test]
fn cdata_cross_run_formatting_preserves_exact_outside_content_and_namespace_context() {
    let input = doc(
        "<w:p xmlns:q='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><q:r><q:rPr><q:i/></q:rPr><q:t><![CDATA[ab<&>]]></q:t></q:r><w:r><w:rPr><w:b/></w:rPr><w:t>cd</w:t></w:r></w:p>",
    );
    let out = apply(
        &input,
        &[request(
            2,
            7,
            "<&>cd",
            " 插入<&>\n🙂 ",
            serde_json::json!({"color":"00ff00"}),
        )],
    );
    assert_eq!(text(&out.bytes), "ab 插入<&>\n🙂 ");
    let parts = unzip(&out.bytes);
    let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    assert!(xml.contains("<![CDATA[ab"));
    assert!(xml.contains("<w:rPr><w:b/></w:rPr>"));
}

#[test]
fn bookmarks_count_controls_and_support_formatted_then_plain_reediting() {
    let input = doc(
        "<w:p><w:r><w:t>A</w:t><w:tab/></w:r><w:bookmarkStart w:id='1' w:name='field'/><w:r><w:br/><w:t>中</w:t></w:r><w:bookmarkEnd w:id='1'/><w:r><w:t>Z</w:t></w:r></w:p>",
    );
    let inventory = bookmarks::inventory(&input, &Limits::default()).unwrap();
    let row: bookmarks::BookmarkRecord =
        serde_json::from_slice(inventory.bytes.strip_suffix(b"\n").unwrap()).unwrap();
    assert!(row.text_editable);
    assert_eq!(row.start.unwrap().byte_offset, 2);
    assert_eq!(row.end.unwrap().byte_offset, 6);
    let mut edit = request(0, 0, "\n中", "a\tb\nc", serde_json::json!({"bold":true}));
    edit.target = TextTarget::Bookmark {
        part: "word/document.xml".into(),
        name: "field".into(),
    };
    let out = apply(&input, &[edit.clone()]);
    assert_eq!(text(&out.bytes), "A\ta\tb\ncZ");
    edit.expected_text = "a\tb\nc".into();
    edit.replacement = "done".into();
    edit.format = None;
    let again = apply(&out.bytes, &[edit]);
    assert_eq!(text(&again.bytes), "A\tdoneZ");
}

#[test]
fn zero_width_bookmarks_and_empty_paragraphs_insert_complete_formatted_runs() {
    for middle in ["", "<w:r><w:rPr><w:i/></w:rPr><w:t/></w:r>"] {
        let input = doc(&format!(
            "<w:p><w:bookmarkStart w:id='0' w:name='field'/>{middle}<w:bookmarkEnd w:id='0'/></w:p>"
        ));
        let mut edit = request(0, 0, "", "new\tline\n", serde_json::json!({"bold":false}));
        edit.target = TextTarget::Bookmark {
            part: "word/document.xml".into(),
            name: "field".into(),
        };
        assert_eq!(text(&apply(&input, &[edit]).bytes), "new\tline\n");
    }
    let input = doc("<w:p/>");
    assert_eq!(
        text(
            &apply(
                &input,
                &[request(
                    0,
                    0,
                    "",
                    "new\n",
                    serde_json::json!({"font":"Arial"})
                )]
            )
            .bytes
        ),
        "new\n"
    );
}

#[test]
fn legacy_requests_and_reports_remain_serialization_compatible() {
    let old = r#"{"target":{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":0,"end_byte":1},"expected_text":"a","replacement":"b"}"#;
    let edit: TextEdit = serde_json::from_str(old).unwrap();
    assert!(edit.format.is_none());
    assert_eq!(serde_json::to_string(&edit).unwrap(), old);
    let out = apply(&doc("<w:p><w:r><w:t>a</w:t></w:r></w:p>"), &[edit]);
    assert_eq!(out.report.schema_version, 1);
    let data = serde_json::to_value(out.report).unwrap();
    assert!(data["edits"][0].get("format_sha256").is_none());
    assert!(data["edits"][0].get("rendered_sha256").is_none());
    let decoded: document_edit::EditReport = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), data);
}

#[test]
fn format_input_is_strict_and_value_limits_apply_before_editing() {
    for invalid in [
        r#"null"#,
        r#"{}"#,
        r#"{"bold":null}"#,
        r#"{"bold":true,"bold":false}"#,
        r#"{"other":true}"#,
        r#"{"font":""}"#,
        r#"{"color":"theme:1"}"#,
        r#"{"language":"bad tag"}"#,
        r#"{"half_points":1}"#,
        r#"{"half_points":401}"#,
    ] {
        let raw = format!(
            r#"{{"target":{{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":0,"end_byte":1}},"expected_text":"a","replacement":"b","format":{invalid}}}"#
        );
        match serde_json::from_str::<TextEdit>(&raw) {
            Err(_) => (),
            Ok(edit) => assert!(
                document_edit::validate_request(&"0".repeat(64), &[edit]).is_err(),
                "{invalid}"
            ),
        }
    }
    let mut edit = request(0, 1, "a", "", serde_json::json!({"bold":false}));
    assert!(document_edit::validate_request(&"0".repeat(64), &[edit.clone()]).is_err());
    edit.replacement = "b".into();
    edit.format = Some(InlineFormat {
        font: Some("a".repeat(129)),
        ..Default::default()
    });
    assert!(document_edit::validate_request(&"0".repeat(64), &[edit]).is_err());
}

#[test]
fn ambiguous_formats_identities_revisions_and_pagination_controls_are_rejected() {
    for body in [
        "<w:p><w:r xml:id='unique'><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:rPr><w:b/><w:b/></w:rPr><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:rPr><w:rPrChange w:id='1'><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:rPr><w:fitText w:id='1' w:val='100'/></w:rPr><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:rPr><w:p/></w:rPr><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:rPr><w:rPr/></w:rPr><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:br w:type='page'/><w:t>a</w:t></w:r></w:p>",
        "<w:p><w:r><w:br w:type='column'/><w:t>a</w:t></w:r></w:p>",
    ] {
        let input = doc(body);
        assert!(
            document_edit::edit(
                &input,
                &sha256(&input),
                &[request(0, 1, "a", "b", serde_json::json!({"bold":true}))],
                &Limits::default()
            )
            .is_err(),
            "{body}"
        );
    }
}

#[test]
fn inherited_property_copy_budget_is_checked_and_a_failed_batch_keeps_source() {
    let input = doc(&format!(
        "<w:p><w:r><w:rPr><future:data xmlns:future='urn:future' future:value='{}'/></w:rPr><w:t>abc</w:t></w:r></w:p>",
        "x".repeat(3000)
    ));
    let size = unzip(&input)["word/document.xml"].len();
    let limits = Limits {
        max_part_bytes: size + 1000,
        ..Default::default()
    };
    assert!(matches!(
        document_edit::edit(
            &input,
            &sha256(&input),
            &[request(0, 1, "a", "b", serde_json::json!({"bold":true}))],
            &limits
        ),
        Err(Error::Security {
            code: "OUTPUT_SIZE",
            ..
        })
    ));
    let before = sha256(&input);
    let edits = [
        request(0, 1, "a", "b", serde_json::json!({"bold":true})),
        request(2, 3, "WRONG", "z", serde_json::Value::Null),
    ];
    assert!(document_edit::edit(&input, &before, &edits, &Limits::default()).is_err());
    assert_eq!(sha256(&input), before);
}

#[test]
fn explicit_rgb_replaces_existing_modern_text_paint_and_omission_preserves_it() {
    let ns = "http://schemas.microsoft.com/office/word/2010/wordml";
    for paint in [
        "<w14:noFill/>",
        "<w14:solidFill><w14:srgbClr w14:val='FF0000'/></w14:solidFill>",
        "<w14:gradFill><w14:gsLst><w14:gs w14:pos='0'><w14:srgbClr w14:val='000000'/></w14:gs><w14:gs w14:pos='100000'><w14:srgbClr w14:val='FFFFFF'/></w14:gs></w14:gsLst></w14:gradFill>",
    ] {
        let pr = format!(
            "<w:rPr xmlns:w14='{ns}' xmlns:mc='http://schemas.openxmlformats.org/markup-compatibility/2006' mc:Ignorable='w14'><w:color w:val='000000'/><w14:textFill>{paint}</w14:textFill></w:rPr>"
        );
        let input = doc(&format!("<w:p><w:r>{pr}<w:t>abc</w:t></w:r></w:p>"));
        for color in [true, false] {
            let style = if color {
                serde_json::json!({"color":"12ab34"})
            } else {
                serde_json::json!({"bold":false})
            };
            let out = apply(&input, &[request(1, 2, "b", "X", style)]);
            let parts = unzip(&out.bytes);
            let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
            let tree = roxmltree::Document::parse(xml).unwrap();
            let runs: Vec<_> = tree
                .descendants()
                .filter(|n| n.has_tag_name((W, "r")) && !logical(*n).is_empty())
                .collect();
            assert_eq!(
                runs.iter().map(|n| logical(*n)).collect::<Vec<_>>(),
                ["a", "X", "c"]
            );
            for run in [runs[0], runs[2]] {
                let p = run.children().find(|n| n.has_tag_name((W, "rPr"))).unwrap();
                assert_eq!(&xml[p.range()], pr);
            }
            let p = runs[1]
                .children()
                .find(|n| n.has_tag_name((W, "rPr")))
                .unwrap();
            let fill = p
                .children()
                .find(|n| n.has_tag_name((ns, "textFill")))
                .unwrap();
            if color {
                let solid = fill
                    .children()
                    .find(|n| n.has_tag_name((ns, "solidFill")))
                    .unwrap();
                let rgb = solid
                    .children()
                    .find(|n| n.has_tag_name((ns, "srgbClr")))
                    .unwrap();
                assert_eq!(rgb.attribute((ns, "val")), Some("12AB34"));
                assert!(!fill.descendants().any(|n|n.has_tag_name((ns,"gradFill")) || n.has_tag_name((ns,"noFill"))));
            } else {
                assert!(xml[fill.range()].contains(paint));
            }
        }
    }
}

#[test]
fn text_identity_is_kept_by_plain_edits_and_rejected_before_splitting() {
    let input = doc("<w:p><w:r><w:t xml:id='unique-text'>a</w:t></w:r></w:p>");
    let simple = apply(&input, &[request(0, 1, "a", "b", serde_json::Value::Null)]);
    let parts = unzip(&simple.bytes);
    assert_eq!(
        std::str::from_utf8(&parts["word/document.xml"])
            .unwrap()
            .matches("xml:id='unique-text'")
            .count(),
        1
    );
    for (value, format) in [
        ("b", serde_json::json!({"bold":true})),
        ("b\nc", serde_json::Value::Null),
        ("b\tc", serde_json::Value::Null),
    ] {
        assert!(matches!(
            document_edit::edit(
                &input,
                &sha256(&input),
                &[request(0, 1, "a", value, format)],
                &Limits::default()
            ),
            Err(Error::Security {
                code: "EDIT_UNSUPPORTED",
                ..
            })
        ));
    }
}
