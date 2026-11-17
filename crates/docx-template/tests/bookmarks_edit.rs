mod common;
use common::*;
use docx_template::{
    Error, Limits, bookmarks, document,
    document_edit::{self, TextEdit, TextTarget},
    sha256,
};

fn inventory(input: &[u8]) -> Vec<bookmarks::BookmarkRecord> {
    bookmarks::inventory(input, &Limits::default())
        .unwrap()
        .bytes
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect()
}
fn text(input: &[u8]) -> Vec<String> {
    document::extract(input, &Limits::default())
        .unwrap()
        .bytes
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| {
            serde_json::from_slice::<document::TextRecord>(l)
                .unwrap()
                .text
        })
        .collect()
}
fn range(
    paragraph: usize,
    start: usize,
    end: usize,
    expected: &str,
    replacement: &str,
) -> TextEdit {
    TextEdit {
        target: TextTarget::Range {
            part: "word/document.xml".into(),
            paragraph,
            start_byte: start,
            end_byte: end,
        },
        expected_text: expected.into(),
        replacement: replacement.into(),
        format: None,
    }
}
fn bookmark(name: &str, expected: &str, replacement: &str) -> TextEdit {
    TextEdit {
        target: TextTarget::Bookmark {
            part: "word/document.xml".into(),
            name: name.into(),
        },
        expected_text: expected.into(),
        replacement: replacement.into(),
        format: None,
    }
}
fn apply(input: &[u8], edits: &[TextEdit]) -> document_edit::EditOutput {
    document_edit::edit(input, &sha256(input), edits, &Limits::default()).unwrap()
}
fn security(error: Result<document_edit::EditOutput, Error>, code: &str) {
    assert!(matches!(error,Err(Error::Security {code:actual,..}) if actual==code));
}

#[test]
fn inventory_pairs_ids_and_uses_current_logical_unicode_positions() {
    let input = doc(
        "<w:p><w:r><w:t>中文</w:t></w:r><w:bookmarkStart w:id='0' w:name='name'/><w:r><w:t>&amp;🙂</w:t></w:r><w:bookmarkEnd w:id='0'/><w:bookmarkStart w:id='1' w:name='_GoBack'/><w:bookmarkEnd w:id='1'/></w:p><w:p><w:bookmarkStart w:id='2' w:name='cross'/><w:r><w:t>x</w:t></w:r></w:p><w:p><w:r><w:t>y</w:t></w:r><w:bookmarkEnd w:id='2'/></w:p>",
    );
    let rows = inventory(&input);
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0].start,
        Some(bookmarks::Position {
            paragraph: 0,
            byte_offset: 6
        })
    );
    assert_eq!(
        rows[0].end,
        Some(bookmarks::Position {
            paragraph: 0,
            byte_offset: 11
        })
    );
    assert!(rows[0].text_editable);
    assert!(rows[1].editor_marker && rows[1].hidden && !rows[1].text_editable);
    assert_eq!(rows[2].reason.as_deref(), Some("CROSS_PARAGRAPH"));
    let report = bookmarks::inventory(&input, &Limits::default())
        .unwrap()
        .report;
    assert_eq!(
        (
            report.records,
            report.editor_markers,
            report.business_bookmarks
        ),
        (3, 1, 2)
    );
}

#[test]
fn no_bookmarks_is_a_valid_empty_inventory_and_does_not_prevent_editing() {
    let input = doc("<w:p><w:r><w:t>before</w:t></w:r></w:p><w:p/>");
    let out = bookmarks::inventory(&input, &Limits::default()).unwrap();
    assert_eq!(out.report.records, 0);
    assert!(out.bytes.is_empty());
    let edited = apply(
        &input,
        &[
            range(0, 0, 6, "before", "after"),
            range(1, 0, 0, "", "新段内容"),
        ],
    );
    assert_eq!(text(&edited.bytes), ["after", "新段内容"]);
}

#[test]
fn bookmark_text_replacement_keeps_runs_markers_styles_and_other_parts_exact() {
    let input = doc(
        "<w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr><w:r><w:t>prefix:</w:t></w:r><w:bookmarkStart w:id='0' w:name='case'/><w:r><w:rPr><w:b/></w:rPr><w:t>张</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>三&amp;四</w:t></w:r><w:bookmarkEnd w:id='0'/><w:r><w:t>:suffix</w:t></w:r></w:p>",
    );
    let out = apply(&input, &[bookmark("case", "张三&四", " 李<&>🙂 ")]);
    assert_eq!(text(&out.bytes), ["prefix: 李<&>🙂 :suffix"]);
    assert_eq!(inventory(&out.bytes)[0].name, "case");
    let before = unzip(&input);
    let after = unzip(&out.bytes);
    for (part, bytes) in &before {
        if part != "word/document.xml" {
            assert_eq!(&after[part], bytes);
        }
    }
    let xml = String::from_utf8(after["word/document.xml"].clone()).unwrap();
    assert!(xml.contains("<w:rPr><w:b/></w:rPr>"));
    assert!(xml.contains("<w:rPr><w:i/></w:rPr>"));
    assert!(xml.contains("<w:pPr><w:pStyle w:val='Body'/></w:pPr>"));
    assert!(xml.contains("<w:bookmarkStart w:id='0' w:name='case'/>"));
    assert!(xml.contains("<w:bookmarkEnd w:id='0'/>"));
    assert_eq!(out.report.output_sha256, sha256(&out.bytes));
    assert_eq!(out.report.changed_parts.len(), 1);
}

#[test]
fn zero_width_bookmarks_insert_inside_the_markers_without_requirements_for_a_run() {
    let input = doc(
        "<w:p><w:r><w:t>left</w:t></w:r><w:bookmarkStart w:id='0' w:name='empty'/><w:bookmarkEnd w:id='0'/><w:r><w:t>right</w:t></w:r></w:p>",
    );
    let out = apply(&input, &[bookmark("empty", "", "value")]);
    assert_eq!(text(&out.bytes), ["leftvalueright"]);
    let rows = inventory(&out.bytes);
    assert_eq!(rows[0].start.as_ref().unwrap().byte_offset, 4);
    assert_eq!(rows[0].end.as_ref().unwrap().byte_offset, 9);
}

#[test]
fn disjoint_edits_in_one_text_element_use_original_coordinates_and_cdata_entities() {
    let input = doc("<w:p><w:r><w:t><![CDATA[甲<乙]]>&amp;丙🙂丁</w:t></w:r></w:p>");
    let current = text(&input)[0].clone();
    assert_eq!(current, "甲<乙&丙🙂丁");
    let out = apply(
        &input,
        &[range(0, 0, 3, "甲", "始"), range(0, 15, 18, "丁", "终")],
    );
    assert_eq!(text(&out.bytes), ["始<乙&丙🙂终"]);
    let reversed = apply(
        &input,
        &[range(0, 15, 18, "丁", "终"), range(0, 0, 3, "甲", "始")],
    );
    assert_eq!(unzip(&out.bytes), unzip(&reversed.bytes));
}

#[test]
fn invalid_preconditions_and_overlapping_batches_fail_before_returning_any_output() {
    let input = doc("<w:p><w:r><w:t>中文abcdef</w:t></w:r></w:p>");
    let limits = Limits::default();
    security(
        document_edit::edit(
            &input,
            &"0".repeat(64),
            &[range(0, 0, 3, "中", "x")],
            &limits,
        ),
        "DOCUMENT_CONFLICT",
    );
    for requests in [
        vec![range(0, 1, 3, "", "x")],
        vec![range(0, 0, 3, "错", "x")],
        vec![range(9, 0, 1, "a", "x")],
        vec![range(0, 4, 1, "", "x")],
    ] {
        security(
            document_edit::edit(&input, &sha256(&input), &requests, &limits),
            "DOCUMENT_CONFLICT",
        );
    }
    for requests in [
        vec![range(0, 0, 6, "中文", "a"), range(0, 3, 6, "文", "b")],
        vec![range(0, 6, 6, "", "x"), range(0, 6, 6, "", "y")],
        vec![range(0, 6, 7, "a", "x"), range(0, 7, 7, "", "y")],
    ] {
        security(
            document_edit::edit(&input, &sha256(&input), &requests, &limits),
            "EDIT_CONFLICT",
        );
    }
    assert_eq!(text(&input), ["中文abcdef"]);
}

#[test]
fn editor_cross_paragraph_interleaved_and_complex_bookmarks_are_not_silently_filled() {
    for body in [
        "<w:p><w:bookmarkStart w:id='0' w:name='x'/></w:p><w:p><w:bookmarkEnd w:id='0'/></w:p>",
        "<w:p><w:bookmarkStart w:id='0' w:name='x'/><w:bookmarkStart w:id='1' w:name='inner'/><w:bookmarkEnd w:id='1'/><w:bookmarkEnd w:id='0'/></w:p>",
        "<w:p><w:bookmarkStart w:id='0' w:name='x'/><w:fldSimple w:instr='DATE'><w:r><w:t>date</w:t></w:r></w:fldSimple><w:bookmarkEnd w:id='0'/></w:p>",
        "<w:p><w:bookmarkStart w:id='0' w:name='x'/><w:r><w:fldChar w:fldCharType='begin'/></w:r><w:bookmarkEnd w:id='0'/></w:p>",
    ] {
        let input = doc(body);
        assert!(!inventory(&input)[0].text_editable);
        security(
            document_edit::edit(
                &input,
                &sha256(&input),
                &[bookmark("x", "", "new")],
                &Limits::default(),
            ),
            "EDIT_UNSUPPORTED",
        );
    }
    let input =
        doc("<w:p><w:bookmarkStart w:id='0' w:name='_GoBack'/><w:bookmarkEnd w:id='0'/></w:p>");
    security(
        document_edit::edit(
            &input,
            &sha256(&input),
            &[bookmark("_GoBack", "", "new")],
            &Limits::default(),
        ),
        "EDIT_UNSUPPORTED",
    );
}

#[test]
fn malformed_pairs_names_ids_and_reversed_markers_are_rejected() {
    for markers in [
        "<w:bookmarkStart w:id='0' w:name='x'/>",
        "<w:bookmarkStart w:id='0' w:name='x'/><w:bookmarkEnd w:id='1'/>",
        "<w:bookmarkEnd w:id='0'/><w:bookmarkStart w:id='0' w:name='x'/>",
        "<w:bookmarkStart w:id='0' w:name='x'/><w:bookmarkStart w:id='00' w:name='y'/><w:bookmarkEnd w:id='0'/><w:bookmarkEnd w:id='00'/>",
        "<w:bookmarkStart w:id='0' w:name='x'/><w:bookmarkEnd w:id='0'/><w:bookmarkStart w:id='1' w:name='x'/><w:bookmarkEnd w:id='1'/>",
        "<w:bookmarkStart w:id='-1' w:name='x'/><w:bookmarkEnd w:id='-1'/>",
    ] {
        let input = doc(&format!("<w:p>{markers}</w:p>"));
        assert!(matches!(
            bookmarks::inventory(&input, &Limits::default()),
            Err(Error::Security {
                code: "BOOKMARK_STRUCTURE",
                ..
            })
        ));
    }
}

#[test]
fn no_marker_crossing_complex_inline_or_protected_document_mutation() {
    let input = doc(
        "<w:p><w:r><w:t>abc</w:t></w:r><w:bookmarkStart w:id='0' w:name='x'/><w:r><w:t>def</w:t></w:r><w:bookmarkEnd w:id='0'/></w:p>",
    );
    security(
        document_edit::edit(
            &input,
            &sha256(&input),
            &[range(0, 0, 6, "abcdef", "x")],
            &Limits::default(),
        ),
        "EDIT_UNSUPPORTED",
    );
    for inline in [
        "<w:hyperlink><w:r><w:t>x</w:t></w:r></w:hyperlink>",
        "<w:sdt><w:sdtContent><w:r><w:t>x</w:t></w:r></w:sdtContent></w:sdt>",
        "<w:ins><w:r><w:t>x</w:t></w:r></w:ins>",
    ] {
        let input = doc(&format!("<w:p>{inline}</w:p>"));
        security(
            document_edit::edit(
                &input,
                &sha256(&input),
                &[range(0, 0, 1, "x", "y")],
                &Limits::default(),
            ),
            "EDIT_UNSUPPORTED",
        );
    }
    let mut p = parts("<w:p><w:r><w:t>x</w:t></w:r></w:p>");
    p.insert(
        "word/settings.xml".into(),
        format!("<w:settings xmlns:w='{W}'><w:documentProtection w:enforcement='1'/></w:settings>")
            .into_bytes(),
    );
    let input = archive(&p);
    security(
        document_edit::edit(
            &input,
            &sha256(&input),
            &[range(0, 0, 1, "x", "y")],
            &Limits::default(),
        ),
        "EDIT_UNSUPPORTED",
    );
}

#[test]
fn request_wire_is_strict_for_empty_and_nonempty_operations_and_bounds_values() {
    for good in [
        r#"{"op":"info"}"#,
        r#"{"op":"extract_text"}"#,
        r#"{"op":"bookmarks"}"#,
    ] {
        assert!(serde_json::from_str::<document::Request>(good).is_ok());
    }
    for bad in [
        r#"{"op":"info","extra":true}"#,
        r#"{"op":"bookmarks","extra":true}"#,
        r#"{"op":"bookmarks","op":"info"}"#,
        r#"{"op":"edit","expected_input_sha256":"x","edits":[],"extra":true}"#,
        r#"{"op":"edit","expected_input_sha256":"x","edits":[{"target":{"kind":"bookmark","part":"word/document.xml","name":"x","extra":true},"expected_text":"","replacement":"x"}]}"#,
    ] {
        assert!(
            serde_json::from_str::<document::Request>(bad).is_err(),
            "{bad}"
        );
    }
    let input = doc("<w:p/>");
    assert!(
        document_edit::edit(
            &input,
            &sha256(&input),
            &[range(0, 0, 0, "", "control\u{1}")],
            &Limits::default()
        )
        .is_err()
    );
    let limits = Limits {
        max_zip_bytes: input.len(),
        ..Limits::default()
    };
    assert!(
        document_edit::edit(
            &input,
            &sha256(&input),
            &[range(0, 0, 0, "", &"x".repeat(input.len()))],
            &limits
        )
        .is_err()
    );
}

#[test]
fn disabled_protection_is_preserved_and_bookmark_counts_are_bounded() {
    let mut parts = parts("<w:p><w:r><w:t>x</w:t></w:r></w:p>");
    let settings=format!("<w:settings xmlns:w='{W}'><w:documentProtection w:enforcement='0' w:edit='readOnly'/></w:settings>").into_bytes();
    parts.insert("word/settings.xml".into(), settings.clone());
    let input = archive(&parts);
    let output = apply(&input, &[range(0, 0, 1, "x", "y")]);
    assert_eq!(unzip(&output.bytes)["word/settings.xml"], settings);
    let limited = Limits {
        max_tag_occurrences: 1,
        ..Limits::default()
    };
    for body in [
        "<w:p><w:bookmarkStart w:id='0' w:name='x'/><w:bookmarkEnd w:id='0'/><w:bookmarkStart w:id='1' w:name='y'/><w:bookmarkEnd w:id='1'/></w:p>",
        "<w:p><w:bookmarkEnd w:id='0'/><w:bookmarkEnd w:id='1'/></w:p>",
    ] {
        assert!(matches!(
            bookmarks::inventory(&doc(body), &limited),
            Err(Error::Security {
                code: "BOOKMARK_LIMIT",
                ..
            })
        ));
    }
}

#[test]
fn inventory_matches_revision_math_textbox_and_annotation_paragraph_indices() {
    let mut parts = parts(
        "<w:p><w:del><w:r><w:t>old</w:t></w:r></w:del><w:r><w:t>new</w:t></w:r><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath><w:bookmarkStart w:id='0' w:name='main'/><w:bookmarkEnd w:id='0'/><w:r><w:drawing><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r><w:bookmarkStart w:id='1' w:name='box'/><w:bookmarkEnd w:id='1'/></w:p></w:txbxContent></w:drawing></w:r></w:p>",
    );
    parts.insert("word/footnotes.xml".into(),format!("<w:footnotes xmlns:w='{W}'><w:footnote w:id='-1' w:type='separator'><w:p><w:bookmarkStart w:id='0' w:name='separator'/><w:bookmarkEnd w:id='0'/></w:p></w:footnote><w:footnote w:id='4'><w:p><w:r><w:t>note</w:t></w:r><w:bookmarkStart w:id='1' w:name='note'/><w:bookmarkEnd w:id='1'/></w:p></w:footnote></w:footnotes>").into_bytes());
    let input = archive(&parts);
    let rows = inventory(&input);
    assert_eq!(
        rows[0].start,
        Some(bookmarks::Position {
            paragraph: 0,
            byte_offset: 4
        })
    );
    assert_eq!(
        rows[1].start,
        Some(bookmarks::Position {
            paragraph: 1,
            byte_offset: 3
        })
    );
    assert!(rows[2].start.is_none() && !rows[2].text_editable);
    assert_eq!(
        rows[3].start,
        Some(bookmarks::Position {
            paragraph: 0,
            byte_offset: 4
        })
    );
    assert_eq!(text(&input), ["newx", "box", "note"]);
}

#[test]
fn full_bookmark_capacity_in_one_paragraph_is_supported_without_unbounded_reports() {
    use std::fmt::Write;
    let mut body = String::from("<w:p>");
    for index in 0..10_000 {
        write!(
            body,
            "<w:bookmarkStart w:id='{index}' w:name='field{index}'/><w:bookmarkEnd w:id='{index}'/>"
        )
        .unwrap();
    }
    body.push_str("</w:p>");
    let output = bookmarks::inventory(&doc(&body), &Limits::default()).unwrap();
    assert_eq!(output.report.records, 10_000);
    assert_eq!(output.report.business_bookmarks, 10_000);
    assert_eq!(output.bytes.iter().filter(|b| **b == b'\n').count(), 10_000);
    assert!(output.bytes.len() < 8 * 1024 * 1024);
    assert!(serde_json::to_vec(&output.report).unwrap().len() < 1024);
}

#[test]
fn protected_documents_never_advertise_a_bookmark_as_text_editable() {
    let body = "<w:p><w:bookmarkStart w:id='0' w:name='x'/><w:r><w:t>x</w:t></w:r><w:bookmarkEnd w:id='0'/></w:p>";
    for enabled in ["1", "true", "on", "unknown"] {
        let mut p = parts(body);
        p.insert("word/settings.xml".into(),format!("<w:settings xmlns:w='{W}'><w:documentProtection w:enforcement='{enabled}'/></w:settings>").into_bytes());
        let input = archive(&p);
        let rows = inventory(&input);
        assert!(!rows[0].text_editable);
        assert_eq!(rows[0].reason.as_deref(), Some("DOCUMENT_PROTECTION"));
        security(
            document_edit::edit(
                &input,
                &sha256(&input),
                &[bookmark("x", "x", "y")],
                &Limits::default(),
            ),
            "EDIT_UNSUPPORTED",
        );
    }
    for disabled in ["0", "false", "off"] {
        let mut p = parts(body);
        p.insert("word/settings.xml".into(),format!("<w:settings xmlns:w='{W}'><w:documentProtection w:enforcement='{disabled}'/></w:settings>").into_bytes());
        let input = archive(&p);
        assert!(inventory(&input)[0].text_editable);
        assert_eq!(
            text(&apply(&input, &[bookmark("x", "x", "y")]).bytes),
            ["y"]
        );
    }
}
