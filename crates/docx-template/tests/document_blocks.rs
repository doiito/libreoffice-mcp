mod common;
use common::*;
use docx_template::{
    Error, Limits, document,
    document_blocks::{self, BlockEdit},
    document_create, sha256,
};
use serde_json::{Value, json};

fn edit(kind: &str, index: usize, expected: &str, position: &str, blocks: Value) -> BlockEdit {
    let mut target = json!({"kind":kind,"part":"word/document.xml"});
    target[if kind == "paragraph" {
        "paragraph"
    } else {
        "table"
    }] = index.into();
    serde_json::from_value(
        json!({"target":target,"expected_text":expected,"position":position,"blocks":blocks}),
    )
    .unwrap()
}
fn bookmark_edit(name: &str, expected: &str, position: &str, blocks: Value) -> BlockEdit {
    serde_json::from_value(json!({
        "target":{"kind":"bookmark","part":"word/document.xml","name":name},
        "expected_text":expected,"position":position,"blocks":blocks
    }))
    .unwrap()
}
fn p(text: &str) -> Value {
    json!({"kind":"paragraph","runs":[{"text":text}]})
}
fn table(text: &str) -> Value {
    json!({"kind":"table","column_widths":[2000],"rows":[{"cells":[{"blocks":[p(text)]}]}]})
}
fn apply(input: &[u8], edits: &[BlockEdit]) -> document_blocks::BlockEditOutput {
    document_blocks::edit(input, &sha256(input), edits, &Limits::default()).unwrap()
}
fn created(body: Value) -> Vec<u8> {
    let spec =
        serde_json::from_value(json!({"body":body,"header":[p("HEADER")],"footer":[p("FOOTER")]}))
            .unwrap();
    document_create::create(&spec, &Limits::default())
        .unwrap()
        .bytes
}
fn unsupported(input: &[u8], edits: &[BlockEdit]) {
    assert!(matches!(
        document_blocks::edit(input, &sha256(input), edits, &Limits::default()),
        Err(Error::Security {
            code: "EDIT_UNSUPPORTED",
            ..
        })
    ));
}
fn records(input: &[u8]) -> Vec<document::TextRecord> {
    document::extract(input, &Limits::default())
        .unwrap()
        .bytes
        .split(|b| *b == b'\n')
        .filter(|b| !b.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}
#[test]
fn original_coordinate_batch_inserts_tables_and_preserves_every_outside_byte() {
    let input = doc(
        "<!--before--><w:p w:rsidR='F00'><w:pPr><w:keepNext/></w:pPr><w:r><w:t>FIRST</w:t></w:r></w:p>\n<!--middle--><w:p><w:r><w:t>SECOND</w:t></w:r></w:p><w:p><w:r><w:t>THIRD</w:t></w:r></w:p>",
    );
    let output = apply(
        &input,
        &[
            edit(
                "paragraph",
                0,
                "FIRST",
                "after",
                json!([table("表格<&>🙂")]),
            ),
            edit(
                "paragraph",
                1,
                "SECOND",
                "replace",
                json!([p("替换\n行\t格")]),
            ),
            edit("paragraph", 2, "THIRD", "after", json!([p("尾")])),
        ],
    );
    let before = unzip(&input);
    let after = unzip(&output.bytes);
    for (name, bytes) in &before {
        if name != "word/document.xml" {
            assert_eq!(&after[name], bytes, "{name}")
        }
    }
    let a = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    let b = std::str::from_utf8(&before["word/document.xml"]).unwrap();
    let root = roxmltree::Document::parse(a).unwrap();
    let first = root
        .descendants()
        .find(|n| n.has_tag_name((W, "p")) && a[n.range()].contains("FIRST"))
        .unwrap();
    assert!(b.contains(&a[first.range()]));
    assert!(a.contains("\n<!--middle-->"));
    assert!(a.ends_with("<w:sectPr/></w:body></w:document>"));
    assert_eq!(
        visible(&after["word/document.xml"]),
        "FIRST表格<&>🙂替换\n行\t格THIRD尾"
    );
    assert_eq!(
        output
            .report
            .edits
            .iter()
            .map(|e| e.index)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(output.report.output_sha256, sha256(&output.bytes));
    assert_eq!(
        output.bytes,
        apply(
            &input,
            &[
                edit(
                    "paragraph",
                    0,
                    "FIRST",
                    "after",
                    json!([table("表格<&>🙂")])
                ),
                edit(
                    "paragraph",
                    1,
                    "SECOND",
                    "replace",
                    json!([p("替换\n行\t格")])
                ),
                edit("paragraph", 2, "THIRD", "after", json!([p("尾")]))
            ]
        )
        .bytes
    );
}
#[test]
fn replaces_and_deletes_complete_blocks_and_supports_reediting_actual_output() {
    let input = created(json!([p("DELETE"), table("OLD"), p("KEEP")]));
    let output = apply(
        &input,
        &[
            edit("paragraph", 0, "DELETE", "replace", json!([])),
            edit(
                "table",
                0,
                "OLD",
                "replace",
                json!([p("NEW"), table("CELL")]),
            ),
        ],
    );
    assert_eq!(
        visible(&unzip(&output.bytes)["word/document.xml"]),
        "NEWCELLKEEP"
    );
    let records = records(&output.bytes);
    let r = records.iter().find(|r| r.text == "CELL").unwrap();
    let next = apply(
        &output.bytes,
        &[edit(
            "paragraph",
            r.paragraph,
            "CELL",
            "before",
            json!([p("IN CELL")]),
        )],
    );
    assert_eq!(
        visible(&unzip(&next.bytes)["word/document.xml"]),
        "NEWIN CELLCELLKEEP"
    );
    let deleted = apply(
        &next.bytes,
        &[edit("table", 0, "IN CELL\nCELL", "replace", json!([]))],
    );
    assert_eq!(
        visible(&unzip(&deleted.bytes)["word/document.xml"]),
        "NEWKEEP"
    );
}
#[test]
fn headers_footers_and_nested_cell_edits_preserve_source_and_shared_definitions() {
    let input = created(json!([table("CELL"), p("BODY")]));
    let mut header = edit("paragraph", 0, "HEADER", "after", json!([p("H2")]));
    let mut footer = edit("paragraph", 0, "FOOTER", "replace", json!([p("F2")]));
    header.target =
        serde_json::from_value(json!({"kind":"paragraph","part":"word/header1.xml","paragraph":0}))
            .unwrap();
    footer.target =
        serde_json::from_value(json!({"kind":"paragraph","part":"word/footer1.xml","paragraph":0}))
            .unwrap();
    let output = apply(
        &input,
        &[
            header,
            footer,
            edit("paragraph", 0, "CELL", "before", json!([table("NESTED")])),
        ],
    );
    let before = unzip(&input);
    let after = unzip(&output.bytes);
    assert_eq!(visible(&after["word/header1.xml"]), "HEADERH2");
    assert_eq!(visible(&after["word/footer1.xml"]), "F2");
    assert_eq!(visible(&after["word/document.xml"]), "NESTEDCELLBODY");
    for (name, data) in &before {
        if !["word/document.xml", "word/header1.xml", "word/footer1.xml"].contains(&name.as_str()) {
            assert_eq!(&after[name], data, "{name}")
        }
    }
    assert_eq!(visible(&before["word/header1.xml"]), "HEADER");
}
#[test]
fn fresh_fragments_bind_their_own_namespace_and_inherit_the_document_default_style() {
    let mut parts = parts("<w:p><w:r><w:t>A</w:t></w:r></w:p>");
    parts.insert("word/document.xml".into(),format!("<document xmlns='{W}' xmlns:w='urn:foreign'><body><p><r><t>A</t></r></p><sectPr/></body></document>").into_bytes());
    let output = apply(
        &archive(&parts),
        &[edit("paragraph", 0, "A", "after", json!([p("B")]))],
    );
    let parts = unzip(&output.bytes);
    let s = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    let doc = roxmltree::Document::parse(s).unwrap();
    assert_eq!(
        doc.descendants()
            .filter(|n| n.has_tag_name((W, "p")))
            .count(),
        2
    );
    assert!(!s.contains("pStyle"));
    assert!(s.contains("<p><r><t>A</t></r></p>"));
    assert_eq!(visible(&parts["word/document.xml"]), "AB");
}
#[test]
fn resolves_real_custom_style_parts_and_number_ids_without_changing_them() {
    let input = created(json!([p("A")]));
    let mut parts = unzip(&input);
    let styles = parts.remove("word/styles.xml").unwrap();
    parts.insert("customXml/styles2.xml".into(), styles);
    let numbers = String::from_utf8(parts["word/numbering.xml"].clone())
        .unwrap()
        .replace("w:numId=\"1\"", "w:numId=\"42\"")
        .replace("w:numId=\"2\"", "w:numId=\"77\"");
    parts.insert("word/numbering.xml".into(), numbers.into_bytes());
    let rel = String::from_utf8(parts["word/_rels/document.xml.rels"].clone())
        .unwrap()
        .replace(
            "Target=\"styles.xml\"",
            "Target=\"../customXml/styles2.xml\"",
        );
    parts.insert("word/_rels/document.xml.rels".into(), rel.into_bytes());
    let output = apply(
        &archive(&parts),
        &[edit(
            "paragraph",
            0,
            "A",
            "after",
            json!([{"kind":"paragraph","style":"heading1","runs":[{"text":"Heading"}]},{"kind":"paragraph","list":"bullet","runs":[{"text":"Bullet"}]},{"kind":"paragraph","list":"decimal","runs":[{"text":"Number"}]}]),
        )],
    );
    let after = unzip(&output.bytes);
    let text = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert!(text.contains("pStyle w:val=\"Heading1\""));
    assert!(text.contains("numId w:val=\"42\""));
    assert!(text.contains("numId w:val=\"77\""));
    for (name, bytes) in parts {
        if name != "word/document.xml" {
            assert_eq!(after[&name], bytes, "{name}")
        }
    }
}
#[test]
fn missing_ambiguous_external_and_overridden_definitions_are_not_guessed() {
    let input = created(json!([p("A")]));
    let list = edit(
        "paragraph",
        0,
        "A",
        "after",
        json!([{"kind":"paragraph","list":"bullet","runs":[{"text":"B"}]}]),
    );
    let heading = edit(
        "paragraph",
        0,
        "A",
        "after",
        json!([{"kind":"paragraph","style":"heading1"}]),
    );
    let original = unzip(&input);
    for (file, from, to, rejection) in [
        (
            "word/_rels/document.xml.rels",
            "Target=\"styles.xml\"",
            "TargetMode=\"External\" Target=\"https://example.invalid/style\"",
            "EDIT_UNSUPPORTED",
        ),
        (
            "word/_rels/document.xml.rels",
            "styles.xml",
            "missing-styles.xml",
            "EDIT_UNSUPPORTED",
        ),
        (
            "word/styles.xml",
            "</w:styles>",
            "<w:style w:type='paragraph' w:styleId='Heading1'/></w:styles>",
            "EDIT_UNSUPPORTED",
        ),
    ] {
        let mut parts = original.clone();
        parts.insert(
            file.into(),
            String::from_utf8(parts[file].clone())
                .unwrap()
                .replace(from, to)
                .into_bytes(),
        );
        let input = archive(&parts);
        assert!(matches!(
            document_blocks::edit(&input, &sha256(&input), std::slice::from_ref(&heading), &Limits::default()),
            Err(Error::Security { code, .. }) if code == rejection
        ));
    }
    for append in [
        "<w:num w:numId='20'><w:abstractNumId w:val='0'/></w:num>",
        "<w:num w:numId='1'><w:abstractNumId w:val='0'/></w:num>",
    ] {
        let mut parts = original.clone();
        parts.insert(
            "word/numbering.xml".into(),
            String::from_utf8(parts["word/numbering.xml"].clone())
                .unwrap()
                .replace("</w:numbering>", &format!("{append}</w:numbering>"))
                .into_bytes(),
        );
        unsupported(&archive(&parts), std::slice::from_ref(&list));
    }
    let mut parts = original;
    parts.insert(
        "word/numbering.xml".into(),
        format!("<w:numbering xmlns:w='{W}'/>").into_bytes(),
    );
    unsupported(&archive(&parts), &[list]);
}
#[test]
fn bookmark_and_range_boundaries_are_preserved_or_rejected_atomically() {
    for (start, end) in [
        ("bookmarkStart w:name='shared'", "bookmarkEnd"),
        ("commentRangeStart", "commentRangeEnd"),
        ("permStart", "permEnd"),
    ] {
        let input = doc(&format!(
            "<w:p><w:{start} w:id='1'/><w:r><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r><w:{end} w:id='1'/></w:p>"
        ));
        unsupported(
            &input,
            &[edit("paragraph", 0, "A", "after", json!([p("X")]))],
        );
        unsupported(
            &input,
            &[edit("paragraph", 1, "B", "before", json!([p("X")]))],
        );
        unsupported(&input, &[edit("paragraph", 0, "A", "replace", json!([]))]);
        let out = apply(
            &input,
            &[
                edit("paragraph", 0, "A", "before", json!([p("X")])),
                edit("paragraph", 1, "B", "after", json!([p("Y")])),
            ],
        );
        assert_eq!(visible(&unzip(&out.bytes)["word/document.xml"]), "XABY");
    }
    let proof = doc(
        "<w:p><w:proofErr w:type='spellStart'/><w:r><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r><w:proofErr w:type='spellEnd'/></w:p>",
    );
    unsupported(
        &proof,
        &[edit("paragraph", 0, "A", "after", json!([p("X")]))],
    );
    unsupported(&proof, &[edit("paragraph", 0, "A", "replace", json!([]))]);
    apply(
        &proof,
        &[edit("paragraph", 0, "A", "before", json!([p("X")]))],
    );
    let broken = doc(
        "<w:p><w:bookmarkStart w:id='01' w:name='A'/><w:bookmarkStart w:id='1' w:name='B'/><w:r><w:t>A</w:t></w:r><w:bookmarkEnd w:id='1'/><w:bookmarkEnd w:id='01'/></w:p>",
    );
    unsupported(
        &broken,
        &[edit("paragraph", 0, "A", "before", json!([p("X")]))],
    );
}
#[test]
fn section_breaks_protected_documents_and_complex_replacements_fail_without_losing_content() {
    let section = doc("<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>A</w:t></w:r></w:p>");
    unsupported(
        &section,
        &[edit("paragraph", 0, "A", "replace", json!([p("B")]))],
    );
    assert_eq!(
        visible(
            &unzip(
                &apply(
                    &section,
                    &[edit("paragraph", 0, "A", "after", json!([p("B")]))]
                )
                .bytes
            )["word/document.xml"]
        ),
        "AB"
    );
    for complex in [
        "<m:oMath><m:r><m:t>A</m:t></m:r></m:oMath>",
        "<w:fldSimple w:instr='DATE'><w:r><w:t>A</w:t></w:r></w:fldSimple>",
        "<w:r><w:fldChar w:fldCharType='begin'/><w:t>A</w:t></w:r>",
        "<w:r><w:drawing/><w:t>A</w:t></w:r>",
        "<w:ins><w:r><w:t>A</w:t></w:r></w:ins>",
    ] {
        let input = doc(&format!("<w:p>{complex}</w:p>"));
        unsupported(
            &input,
            &[edit("paragraph", 0, "A", "replace", json!([p("B")]))],
        );
        apply(
            &input,
            &[edit("paragraph", 0, "A", "before", json!([p("B")]))],
        );
    }
    let mut parts = parts("<w:p><w:r><w:t>A</w:t></w:r></w:p>");
    parts.insert(
        "word/settings.xml".into(),
        format!("<w:settings xmlns:w='{W}'><w:documentProtection w:enforcement='1'/></w:settings>")
            .into_bytes(),
    );
    unsupported(
        &archive(&parts),
        &[edit("paragraph", 0, "A", "before", json!([p("B")]))],
    );
}
#[test]
fn original_coordinate_overlap_nested_targets_and_ambiguous_points_are_conflicts() {
    let input = created(json!([table("A"), p("B")]));
    for edits in [
        vec![
            edit("table", 0, "A", "replace", json!([p("X")])),
            edit("paragraph", 0, "A", "after", json!([p("Y")])),
        ],
        vec![
            edit("paragraph", 1, "B", "before", json!([p("X")])),
            edit("paragraph", 1, "B", "before", json!([p("Y")])),
        ],
        vec![
            edit("paragraph", 1, "B", "replace", json!([p("X")])),
            edit("paragraph", 1, "B", "before", json!([p("Y")])),
        ],
    ] {
        assert!(matches!(
            document_blocks::edit(&input, &sha256(&input), &edits, &Limits::default()),
            Err(Error::Security {
                code: "EDIT_CONFLICT",
                ..
            })
        ));
    }
}
#[test]
fn cell_tail_and_combined_existing_new_table_depth_are_checked() {
    let input = created(json!([table("A"), p("B")]));
    unsupported(
        &input,
        &[edit("paragraph", 0, "A", "after", json!([table("T")]))],
    );
    unsupported(&input, &[edit("paragraph", 0, "A", "replace", json!([]))]);
    let nested = json!({"kind":"table","column_widths":[1000],"rows":[{"cells":[{"blocks":[table("DEEP"),p("END")]}]}]});
    assert!(
        document_blocks::edit(
            &input,
            &sha256(&input),
            &[edit("paragraph", 0, "A", "before", json!([nested]))],
            &Limits::default()
        )
        .is_err()
    );
    let sole = created(json!([p("A")]));
    unsupported(&sole, &[edit("paragraph", 0, "A", "replace", json!([]))]);
    apply(
        &input,
        &[edit(
            "paragraph",
            0,
            "A",
            "replace",
            json!([table("OK"), p("")]),
        )],
    );
}
#[test]
fn request_schema_preconditions_and_aggregate_budgets_are_enforced() {
    let input = created(json!([p("A")]));
    let e = edit("paragraph", 0, "A", "after", json!([p("B")]));
    assert!(document_blocks::validate_request(&"0".repeat(64), &vec![e.clone(); 65]).is_err());
    assert!(document_blocks::validate_request(&"A".repeat(64), std::slice::from_ref(&e)).is_err());
    assert!(
        document_blocks::edit(
            &input,
            &"0".repeat(64),
            std::slice::from_ref(&e),
            &Limits::default()
        )
        .is_err()
    );
    let mut wrong = e.clone();
    wrong.expected_text = "WRONG".into();
    assert!(matches!(
        document_blocks::edit(&input, &sha256(&input), &[wrong], &Limits::default()),
        Err(Error::Security {
            code: "DOCUMENT_CONFLICT",
            ..
        })
    ));
    let blocks: Vec<_> = (0..5001).map(|_| p("")).collect();
    let e = edit("paragraph", 0, "A", "before", json!(blocks));
    assert!(document_blocks::validate_request(&sha256(&input), &[e.clone(), e]).is_err());
    assert!(serde_json::from_value::<BlockEdit>(json!({"target":{"kind":"paragraph","part":"word/document.xml","paragraph":0,"injected":true},"expected_text":"A","position":"after","blocks":[]})).is_err());
    let empty = edit("paragraph", 0, "A", "after", json!([]));
    assert!(document_blocks::validate_request(&sha256(&input), &[empty]).is_err());
}
#[test]
fn output_limits_and_late_batch_conflict_return_no_partial_output() {
    let input = doc("<w:p><w:r><w:t>A</w:t></w:r></w:p>");
    let limits = Limits {
        max_part_bytes: 2000,
        ..Default::default()
    };
    assert!(
        document_blocks::edit(
            &input,
            &sha256(&input),
            &[edit(
                "paragraph",
                0,
                "A",
                "before",
                json!([p(&"X".repeat(2500))])
            )],
            &limits
        )
        .is_err()
    );
    let before = sha256(&input);
    assert!(
        document_blocks::edit(
            &input,
            &before,
            &[
                edit("paragraph", 0, "A", "before", json!([p("B")])),
                edit("paragraph", 55, "MISSING", "replace", json!([]))
            ],
            &Limits::default()
        )
        .is_err()
    );
    assert_eq!(sha256(&input), before);
}
proptest::proptest! {
    #[test]
    fn arbitrary_unicode_insertions_leave_original_paragraph_xml_exact(value in proptest::collection::vec(proptest::char::any(),0..64)) {
        let value:String=value.into_iter().filter(|c|matches!(*c,'\t'|'\n'|'\r'|'\u{20}'..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}')).collect();
        let raw="<w:p w:rsidR='ABCD'><w:pPr><w:keepNext/></w:pPr><w:r><w:t xml:space='preserve'> ORIGINAL </w:t></w:r></w:p>";
        let input=doc(raw);let output=apply(&input,&[edit("paragraph",0," ORIGINAL ","after",json!([p(&value)]))]);let parts=unzip(&output.bytes);
        let xml=std::str::from_utf8(&parts["word/document.xml"]).unwrap();proptest::prop_assert!(xml.contains(raw));
        let rows=records(&output.bytes);proptest::prop_assert_eq!(&rows[1].text,&value.replace("\r\n","\n").replace('\r',"\n"));
    }
}

#[test]
fn text_box_paragraphs_use_the_same_nearest_paragraph_scope_as_extraction() {
    let input = doc(
        "<w:p><w:r><w:t>OUTER</w:t><w:drawing><w:txbxContent><w:p><w:r><w:t>INNER</w:t></w:r></w:p></w:txbxContent></w:drawing></w:r></w:p>",
    );
    let rows = records(&input);
    assert_eq!(
        rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        ["OUTER", "INNER"]
    );
    let output = apply(
        &input,
        &[edit(
            "paragraph",
            0,
            &rows[0].text,
            "before",
            json!([p("NEW")]),
        )],
    );
    assert_eq!(
        records(&output.bytes)
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>(),
        ["NEW", "OUTER", "INNER"]
    );
    unsupported(
        &input,
        &[edit("paragraph", 1, "INNER", "before", json!([p("X")]))],
    );
}

#[test]
fn cross_paragraph_bookmark_replaces_typed_blocks_and_keeps_markers_and_outside_bytes() {
    let input = doc(
        "<w:p w:rsidR='AA'><w:pPr><w:keepNext/></w:pPr><w:r><w:t>PREFIX</w:t></w:r><w:bookmarkStart w:id='7' w:name='section'/><w:r><w:t>A</w:t></w:r></w:p><!--middle--><w:tbl><w:tr><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p w:rsidR='BB'><w:r><w:t>C</w:t></w:r><w:bookmarkEnd w:id='7'/><w:r><w:t>SUFFIX</w:t></w:r></w:p>",
    );
    let original = unzip(&input);
    let output = apply(
        &input,
        &[bookmark_edit(
            "section",
            "A\nB\nC",
            "replace",
            json!([p("NEW"), table("CELL")]),
        )],
    );
    assert_eq!(output.report.schema_version, 2);
    assert_eq!(output.report.edits[0].inserted_blocks, 2);
    let after = unzip(&output.bytes);
    assert_eq!(visible(&after["word/document.xml"]), "PREFIXNEWCELLSUFFIX");
    let xml = std::str::from_utf8(&after["word/document.xml"]).unwrap();
    assert!(
        xml.contains("<w:bookmarkStart w:id='7' w:name='section'/>")
            && xml.contains("<w:bookmarkEnd w:id='7'/>")
            && !xml.contains("<!--middle-->")
    );
    assert!(xml.contains("<w:p w:rsidR='AA'><w:pPr><w:keepNext/></w:pPr><w:r><w:t>PREFIX</w:t></w:r><w:bookmarkStart w:id='7' w:name='section'/></w:p>"));
    assert!(
        xml.contains(
            "<w:p w:rsidR='BB'><w:bookmarkEnd w:id='7'/><w:r><w:t>SUFFIX</w:t></w:r></w:p>"
        )
    );
    for (name, bytes) in original {
        if name != "word/document.xml" {
            assert_eq!(after[&name], bytes, "{name}");
        }
    }
    let inventory = docx_template::bookmarks::inventory(&output.bytes, &Limits::default()).unwrap();
    let row: docx_template::bookmarks::BookmarkRecord =
        serde_json::from_slice(inventory.bytes.split(|byte| *byte == b'\n').next().unwrap())
            .unwrap();
    assert_eq!(row.name, "section");
    assert_eq!(row.reason.as_deref(), Some("CROSS_PARAGRAPH"));

    let second = apply(
        &output.bytes,
        &[bookmark_edit(
            "section",
            "\nNEW\nCELL\n",
            "replace",
            json!([p("AGAIN")]),
        )],
    );
    assert_eq!(
        visible(&unzip(&second.bytes)["word/document.xml"]),
        "PREFIXAGAINSUFFIX"
    );
}

#[test]
fn structural_bookmarks_reject_ambiguous_ranges_and_wrong_preconditions() {
    let same = doc(
        "<w:p><w:bookmarkStart w:id='1' w:name='same'/><w:r><w:t>A</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
    );
    unsupported(
        &same,
        &[bookmark_edit("same", "A", "replace", json!([p("X")]))],
    );

    let nested = doc(
        "<w:p><w:bookmarkStart w:id='1' w:name='outer'/><w:r><w:t>A</w:t></w:r></w:p><w:p><w:bookmarkStart w:id='2' w:name='inner'/><w:r><w:t>B</w:t></w:r><w:bookmarkEnd w:id='2'/></w:p><w:p><w:r><w:t>C</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
    );
    unsupported(
        &nested,
        &[bookmark_edit(
            "outer",
            "A\nB\nC",
            "replace",
            json!([p("X")]),
        )],
    );

    let complex = doc(
        "<w:p><w:bookmarkStart w:id='1' w:name='section'/><w:r><w:t>A</w:t></w:r></w:p><w:sdt><w:sdtContent><w:p><w:r><w:t>B</w:t></w:r></w:p></w:sdtContent></w:sdt><w:p><w:r><w:t>C</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
    );
    unsupported(
        &complex,
        &[bookmark_edit(
            "section",
            "A\nB\nC",
            "replace",
            json!([p("X")]),
        )],
    );

    let normal = doc(
        "<w:p><w:bookmarkStart w:id='1' w:name='section'/><w:r><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
    );
    assert!(matches!(
        document_blocks::edit(
            &normal,
            &sha256(&normal),
            &[bookmark_edit(
                "section",
                "WRONG",
                "replace",
                json!([p("X")])
            )],
            &Limits::default()
        ),
        Err(Error::Security {
            code: "DOCUMENT_CONFLICT",
            ..
        })
    ));
    assert!(
        document_blocks::edit(
            &normal,
            &sha256(&normal),
            &[bookmark_edit("section", "A\nB", "before", json!([p("X")]))],
            &Limits::default()
        )
        .is_err()
    );
    assert!(
        document_blocks::edit(
            &normal,
            &sha256(&normal),
            &[bookmark_edit("section", "A\nB", "replace", json!([]))],
            &Limits::default()
        )
        .is_err()
    );
}

#[test]
fn duplicate_structural_bookmark_edits_conflict_atomically() {
    let input = doc(
        "<w:p><w:bookmarkStart w:id='1' w:name='section'/><w:r><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r><w:bookmarkEnd w:id='1'/></w:p>",
    );
    let request = bookmark_edit("section", "A\nB", "replace", json!([p("X")]));
    assert!(matches!(
        document_blocks::edit(
            &input,
            &sha256(&input),
            &[request.clone(), request],
            &Limits::default()
        ),
        Err(Error::Security {
            code: "EDIT_CONFLICT",
            ..
        })
    ));
}
