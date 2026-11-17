mod common;
use common::*;
use docx_template::{
    ChangeKind, FillOptions, Provenance, TemplateValue as V, analyze_template, blocks::BlockStatus,
    fill_template_values,
};
use std::collections::{BTreeMap, BTreeSet};
fn p(s: &str) -> String {
    format!(
        "<w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>{}</w:t></w:r></w:p>",
        escape(s)
    )
}
fn map(v: &[(&str, V)]) -> BTreeMap<String, V> {
    v.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}
fn text(s: &str) -> V {
    V::Text(s.into())
}
fn fill(body: &str, values: &BTreeMap<String, V>) -> docx_template::FillOutput {
    fill_template_values(&doc(body), values, &FillOptions::default()).unwrap()
}
fn output(result: &docx_template::FillOutput) -> String {
    String::from_utf8(unzip(result.bytes.as_ref().unwrap())["word/document.xml"].clone()).unwrap()
}
fn row(a: &str, b: &str) -> String {
    format!(
        "<w:tr><w:trPr><w:cantSplit/></w:trPr><w:tc><w:tcPr><w:tcW w:w='100'/><w:vMerge w:val='restart'/></w:tcPr>{}</w:tc><w:tc><w:tcPr/>{}</w:tc></w:tr>",
        p(a),
        p(b)
    )
}
fn table(rows: &str) -> String {
    format!(
        "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w='100'/><w:gridCol w:w='200'/></w:tblGrid>{rows}</w:tbl>"
    )
}
#[test]
fn lexical_rows_and_conditions_keep_source_parts_and_original_audit_coordinates() {
    let body = [
        p("before {{global}}"),
        p("{{#each rows}}"),
        p("{{name}} / {{fallback}} / {{global}}"),
        p("{{#if !enabled}}"),
        p("disabled {{name}}"),
        p("{{/if}}"),
        p("{{/each}}"),
        p("after {{global}}"),
    ]
    .concat();
    let original = doc(&body);
    let before = unzip(&original);
    let values = map(&[
        ("global", text("G")),
        (
            "rows",
            V::Rows(vec![
                map(&[("name", text("甲")), ("enabled", V::Bool(false))]),
                map(&[
                    ("name", text("乙")),
                    ("enabled", V::Bool(true)),
                    ("global", text("R")),
                ]),
            ]),
        ),
    ]);
    let opt = FillOptions {
        default_values: map(&[("fallback", text("D"))]),
        ..Default::default()
    };
    let result = fill_template_values(&original, &values, &opt).unwrap();
    let xml = output(&result);
    let visible = visible(xml.as_bytes());
    assert_eq!(visible, "before G甲 / D / Gdisabled 甲乙 / D / Rafter G");
    assert!(!xml.contains("_lomcp"));
    assert_eq!(result.report.schema_version, 3);
    assert_eq!(result.report.blocks.len(), 3);
    assert!(
        result
            .report
            .blocks
            .iter()
            .any(|b| matches!(b.status, BlockStatus::Skipped))
    );
    assert!(result.report.filled.iter().any(|t| t.tag == "fallback"
        && t.provenance == Provenance::Default
        && t.block_path == [1]));
    assert!(
        result
            .report
            .filled
            .iter()
            .any(|t| t.tag == "name" && t.paragraph_index == 5 && t.block_path == [0])
    );
    let after = unzip(result.bytes.as_ref().unwrap());
    for (part, bytes) in &before {
        if part != "word/document.xml" {
            assert_eq!(after[part], *bytes);
        }
    }
    for c in &result.report.changes {
        assert_eq!(
            docx_template::sha256(&before[&c.part][c.original_range.0..c.original_range.1]),
            c.before_sha256
        );
    }
    assert_eq!(
        result
            .report
            .changes
            .iter()
            .filter(|c| c.kind == ChangeKind::BlockExpansion)
            .count(),
        1
    );
    assert_eq!(unzip(&original), before);
    let a = analyze_template(&original, &opt).unwrap();
    assert!(a.defects.is_empty());
    assert_eq!(
        a.tags.iter().find(|t| t.name == "enabled").unwrap().scopes,
        ["rows"]
    );
    assert_eq!(
        a.tags.iter().find(|t| t.name == "name").unwrap().scopes,
        ["rows"]
    );
}
#[test]
fn row_blocks_clone_first_last_data_rows_and_keep_properties() {
    let body = table(
        &[
            row("first {{name}}", "{{#each rows}}"),
            row("middle", "{{name}}"),
            row("last {{name}}", "{{/each}}"),
        ]
        .concat(),
    );
    let result = fill(
        &body,
        &map(&[(
            "rows",
            V::Rows(vec![
                map(&[("name", text("A"))]),
                map(&[("name", text("B"))]),
            ]),
        )]),
    );
    let xml = output(&result);
    assert_eq!(xml.matches("<w:tr>").count(), 6);
    assert_eq!(xml.matches("<w:cantSplit/>").count(), 6);
    assert_eq!(xml.matches("<w:tblGrid>").count(), 1);
    assert_eq!(
        visible(xml.as_bytes()),
        "first AmiddleAlast Afirst BmiddleBlast B"
    );
    assert_eq!(
        result
            .report
            .filled
            .iter()
            .filter(|t| t.paragraph_index == 1)
            .count(),
        2
    );
}
#[test]
fn missing_keeps_complete_block_while_empty_and_false_remove_it() {
    let body = p("{{#each rows}}") + &p("{{name}}") + &p("{{/each}}");
    let result = fill(&body, &BTreeMap::new());
    assert_eq!(unzip(result.bytes.as_ref().unwrap()), unzip(&doc(&body)));
    assert_eq!(result.report.unfilled.len(), 1);
    assert_eq!(result.report.unfilled[0].reason, "missing_block_value");
    let empty = fill(&body, &map(&[("rows", V::Rows(vec![]))]));
    assert_eq!(visible(output(&empty).as_bytes()), "");
    assert!(matches!(empty.report.blocks[0].status, BlockStatus::Empty));
    let cond = p("{{#if flag}}") + &p("inside") + &p("{{/if}}");
    for flag in [false, true] {
        let r = fill(&cond, &map(&[("flag", V::Bool(flag))]));
        assert_eq!(
            visible(output(&r).as_bytes()),
            if flag { "inside" } else { "" }
        );
    }
    assert!(
        fill_template_values(
            &doc(&body),
            &map(&[("rows", text("wrong"))]),
            &FillOptions::default()
        )
        .is_err()
    );
    assert!(
        fill_template_values(
            &doc(&cond),
            &map(&[("flag", text("true"))]),
            &FillOptions::default()
        )
        .is_err()
    );
}
#[test]
fn nested_rows_resolve_inner_outer_and_global_values_without_leaks() {
    let body = [
        p("{{#each groups}}"),
        p("{{name}}:"),
        p("{{#each items}}"),
        p("{{name}}/{{outer}}/{{g}}"),
        p("{{/each}}"),
        p("{{/each}}"),
    ]
    .concat();
    let values = map(&[
        ("g", text("G")),
        (
            "groups",
            V::Rows(vec![map(&[
                ("name", text("parent")),
                ("outer", text("P")),
                (
                    "items",
                    V::Rows(vec![map(&[("name", text("child"))]), BTreeMap::new()]),
                ),
            ])]),
        ),
    ]);
    let result = fill(&body, &values);
    assert_eq!(
        visible(output(&result).as_bytes()),
        "parent:child/P/Gparent/P/G"
    );
    assert!(result.report.filled.iter().any(|t| t.block_path == [0, 1]));
}
#[test]
fn empty_cell_gets_one_legal_paragraph_without_touching_other_cells() {
    let cell = format!(
        "<w:tc><w:tcPr/>{}{}{}</w:tc>",
        p("{{#if flag}}"),
        p("remove"),
        p("{{/if}}")
    );
    let body = table(&format!("<w:tr>{cell}<w:tc>{}</w:tc></w:tr>", p("fixed")));
    let result = fill(&body, &map(&[("flag", V::Bool(false))]));
    let xml = output(&result);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let cells = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "tc")
        .collect::<Vec<_>>();
    assert_eq!(
        cells[0]
            .children()
            .filter(|n| n.tag_name().name() == "p")
            .count(),
        1
    );
    assert_eq!(visible(xml.as_bytes()), "fixed");
}
#[test]
fn cloning_removes_bookmarks_and_allocates_global_paragraph_and_drawing_ids() {
    let inner = "<w:p xmlns:w14='http://schemas.microsoft.com/office/word/2010/wordml' w14:paraId='00000001' w14:textId='00000002'><w:bookmarkStart w:id='4' w:name='common'/><w:r><w:t>{{name}}</w:t></w:r><w:bookmarkEnd w:id='4'/><w:r><w:drawing><wp:inline xmlns:wp='http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing' xmlns:wp14='http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing' wp14:anchorId='00000003' wp14:editId='00000004'><wp:docPr id='5' name='pic'/></wp:inline></w:drawing></w:r></w:p>";
    let body = p("{{#each rows}}") + inner + &p("{{/each}}");
    let mut source = parts(&body);
    source.insert("word/header1.xml".into(),format!("<w:hdr xmlns:w='{W}' xmlns:wp='http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing'><w:p><w:r><w:drawing><wp:docPr id='6' name='fixed'/></w:drawing></w:r></w:p></w:hdr>").into_bytes());
    let result = fill_template_values(
        &archive(&source),
        &map(&[(
            "rows",
            V::Rows(vec![
                map(&[("name", text("A"))]),
                map(&[("name", text("B"))]),
            ]),
        )]),
        &FillOptions::default(),
    )
    .unwrap();
    let xml = output(&result);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let mut ids = BTreeSet::new();
    for a in doc.descendants().flat_map(|n| n.attributes()) {
        if matches!(a.name(), "id" | "paraId" | "textId" | "anchorId" | "editId") {
            let n = if a.name() == "id" {
                a.value().parse::<u32>().unwrap()
            } else {
                u32::from_str_radix(a.value(), 16).unwrap()
            };
            assert!(n > 6);
            assert!(ids.insert(n));
        }
    }
    assert_eq!(ids.len(), 10);
    assert!(!xml.contains("bookmark"));
    assert_eq!(result.report.blocks[0].removed_bookmarks, 2);
    assert_eq!(result.report.blocks[0].reassigned_ids, 10);
    assert_eq!(
        unzip(result.bytes.as_ref().unwrap())["word/header1.xml"],
        source["word/header1.xml"]
    );
}
#[test]
fn nested_clones_never_reuse_inner_ids() {
    let inner = "<w:p xmlns:w14='http://schemas.microsoft.com/office/word/2010/wordml' w14:paraId='00000001'><w:r><w:t>{{name}}</w:t></w:r></w:p>";
    let body = [
        p("{{#each groups}}"),
        p("{{#each items}}"),
        inner.into(),
        p("{{/each}}"),
        p("{{/each}}"),
    ]
    .concat();
    let items = V::Rows(vec![
        map(&[("name", text("a"))]),
        map(&[("name", text("b"))]),
    ]);
    let result = fill(
        &body,
        &map(&[(
            "groups",
            V::Rows(vec![
                map(&[("items", items.clone())]),
                map(&[("items", items)]),
            ]),
        )]),
    );
    let xml = output(&result);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let ids = doc
        .descendants()
        .flat_map(|n| n.attributes())
        .filter(|a| a.name() == "paraId")
        .map(|a| a.value())
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 4);
    assert_eq!(ids.into_iter().collect::<BTreeSet<_>>().len(), 4);
}
#[test]
fn custom_delimiters_multirun_and_original_namespaces_survive() {
    let body = "<w:p><w:r><w:t>[[#ea</w:t></w:r><w:r><w:t>ch 客户]]</w:t></w:r></w:p>".to_owned()
        + &p("[[名称]]")
        + &p("[[/each]]");
    let opt = FillOptions {
        open_delimiter: "[[".into(),
        close_delimiter: "]]".into(),
        ..Default::default()
    };
    let result = fill_template_values(
        &doc(&body),
        &map(&[("客户", V::Rows(vec![map(&[("名称", text("<&中文"))])]))]),
        &opt,
    )
    .unwrap();
    assert_eq!(visible(output(&result).as_bytes()), "<&中文");
}
#[test]
fn expansion_audit_and_output_budgets_fail_atomically() {
    let body = p("{{#each rows}}") + &p("{{name}}") + &p("{{/each}}");
    let values = map(&[("rows", V::Rows(vec![map(&[("name", text("abc"))]); 10]))]);
    let mut opt = FillOptions::default();
    opt.limits.max_tag_occurrences = 5;
    assert!(
        fill_template_values(&doc(&body), &values, &opt)
            .unwrap_err_string()
            .contains("TAG_LIMIT")
    );
}
trait ErrorText {
    fn unwrap_err_string(self) -> String;
}
impl ErrorText for Result<docx_template::FillOutput, docx_template::Error> {
    fn unwrap_err_string(self) -> String {
        match self {
            Ok(_) => panic!("expected rejection"),
            Err(e) => e.to_string(),
        }
    }
}

#[test]
fn removed_tail_boundary_after_nested_table_restores_a_cell_paragraph() {
    let nested = table(&row("nested", "value"));
    let cell = format!("<w:tc>{}{nested}{}</w:tc>", p("{{#if flag}}"), p("{{/if}}"));
    let body = table(&format!("<w:tr>{cell}<w:tc>{}</w:tc></w:tr>", p("fixed")));
    let result = fill(&body, &map(&[("flag", V::Bool(true))]));
    let xml = output(&result);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let outer = doc
        .descendants()
        .find(|n| n.tag_name().name() == "tc")
        .unwrap();
    assert_eq!(
        outer
            .children()
            .rfind(|n| n.is_element())
            .unwrap()
            .tag_name()
            .name(),
        "p"
    );
    assert_eq!(visible(xml.as_bytes()), "nestedvaluefixed");
}
#[test]
fn sdt_and_picture_ids_are_fresh_and_bookmark_condition_keeps_original_ids() {
    let control = "<w:sdt><w:sdtPr><w:id w:val='-7'/><w:tag w:val='name'/><w:text/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>placeholder</w:t></w:r></w:p></w:sdtContent></w:sdt>";
    let drawing = "<w:p><w:r><w:drawing><pic:cNvPr xmlns:pic='http://schemas.openxmlformats.org/drawingml/2006/picture' id='8' name='image'/></w:drawing></w:r></w:p>";
    let body = table(&format!(
        "<w:tr><w:tc>{}</w:tc><w:tc>{control}{drawing}</w:tc></w:tr>{}",
        p("{{#each rows}}"),
        row("tail", "{{/each}}")
    ));
    let result = fill(
        &body,
        &map(&[(
            "rows",
            V::Rows(vec![
                map(&[("name", text("A"))]),
                map(&[("name", text("B"))]),
            ]),
        )]),
    );
    let xml = output(&result);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let ids = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "id" || n.tag_name().name() == "cNvPr")
        .flat_map(|n| n.attributes())
        .filter(|a| a.name() == "val" || a.name() == "id")
        .map(|a| a.value())
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 4);
    assert_eq!(ids.into_iter().collect::<BTreeSet<_>>().len(), 4);
    assert_eq!(visible(xml.as_bytes()), "AtailBtail");
    let bkm = "<w:p><w:bookmarkStart w:id='3' w:name='keep'/><w:r><w:t>inside</w:t></w:r><w:bookmarkEnd w:id='3'/></w:p>";
    let kept = fill(
        &(p("{{#if flag}}") + bkm + &p("{{/if}}")),
        &map(&[("flag", V::Bool(true))]),
    );
    assert!(output(&kept).contains(bkm));
    assert_eq!(kept.report.blocks[0].removed_bookmarks, 0);
}
#[test]
fn unsafe_ids_and_bookmark_references_are_rejected_even_when_empty() {
    for inner in [
        "<w:p><w:r><w:drawing><x:shape xmlns:x='urn:unknown' id='9'/></w:drawing></w:r></w:p>",
        "<w:p><w:hyperlink w:anchor='missing'><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>",
        "<w:p><w:fldSimple w:instr='REF target'><w:r><w:t>ref</w:t></w:r></w:fldSimple></w:p>",
        "<w:p xmlns:w14='http://schemas.microsoft.com/office/word/2010/wordml' w14:paraId='bad'><w:r><w:t>text</w:t></w:r></w:p>",
    ] {
        let source = doc(&(p("{{#each rows}}") + inner + &p("{{/each}}")));
        assert!(
            !analyze_template(&source, &FillOptions::default())
                .unwrap()
                .defects
                .is_empty()
        );
        assert!(
            fill_template_values(
                &source,
                &map(&[("rows", V::Rows(vec![]))]),
                &FillOptions::default()
            )
            .is_err()
        );
    }
}
#[test]
fn multiple_blocks_have_disjoint_original_masks_and_dry_run_validates_everything() {
    let body = [
        p("{{#if a}}"),
        p("first"),
        p("{{/if}}"),
        p("{{g}}"),
        p("{{#if b}}"),
        p("second"),
        p("{{/if}}"),
        p("tail {{g}}"),
    ]
    .concat();
    let values = map(&[
        ("a", V::Bool(true)),
        ("b", V::Bool(false)),
        ("g", text("G")),
    ]);
    let result = fill(&body, &values);
    assert_eq!(visible(output(&result).as_bytes()), "firstGtail G");
    let source = unzip(&doc(&body));
    let xml = &source["word/document.xml"];
    let mut ranges = result
        .report
        .changes
        .iter()
        .map(|c| {
            assert_eq!(
                docx_template::sha256(&xml[c.original_range.0..c.original_range.1]),
                c.before_sha256
            );
            c.original_range
        })
        .collect::<Vec<_>>();
    ranges.sort();
    assert!(ranges.windows(2).all(|w| w[0].1 <= w[1].0));
    let opt = FillOptions {
        dry_run: true,
        ..Default::default()
    };
    let dry = fill_template_values(&doc(&body), &values, &opt).unwrap();
    assert!(dry.bytes.is_none());
    assert_eq!(dry.report.blocks.len(), 2);
}
#[test]
fn nested_row_block_cannot_consume_the_outer_marker_paragraph() {
    let nested = table(
        &[
            row("outer", "{{#each outer}}"),
            row("{{#each inner}}", "data"),
            row("{{/each}}", "{{/each}}"),
        ]
        .concat(),
    );
    assert!(
        analyze_template(&doc(&nested), &FillOptions::default())
            .unwrap()
            .defects
            .iter()
            .any(|d| d.reason.contains("boundary paragraph"))
    );
}

#[test]
fn inherited_default_namespace_in_header_and_text_lines_are_supported() {
    let mut source = parts("<w:p/>");
    source.insert("word/header1.xml".into(),format!("<hdr xmlns='{W}'><p><r><t>{{{{#each rows}}}}</t></r></p><p><pPr><pStyle val='Body'/></pPr><r><t>{{{{name}}}}</t></r></p><p><r><t>{{{{/each}}}}</t></r></p></hdr>").into_bytes());
    let result = fill_template_values(
        &archive(&source),
        &map(&[(
            "rows",
            V::Rows(vec![map(&[(
                "name",
                V::TextLines(vec!["甲".into(), "乙".into()]),
            )])]),
        )]),
        &FillOptions::default(),
    )
    .unwrap();
    let out = unzip(result.bytes.as_ref().unwrap());
    let xml = std::str::from_utf8(&out["word/header1.xml"]).unwrap();
    let header = roxmltree::Document::parse(xml).unwrap();
    assert_eq!(visible(xml.as_bytes()), "甲乙");
    assert_eq!(
        header
            .descendants()
            .filter(|n| n.tag_name().name() == "p")
            .count(),
        2
    );
    assert!(!xml.contains("_lomcp"));
    assert_eq!(out["word/document.xml"], source["word/document.xml"]);
}
#[test]
fn protected_blocks_fail_without_affecting_ordinary_protected_scalar_fill() {
    let mut source = parts(&(p("{{#if flag}}") + &p("{{name}}") + &p("{{/if}}")));
    source.insert(
        "word/settings.xml".into(),
        format!("<w:settings xmlns:w='{W}'><w:documentProtection w:enforcement='1'/></w:settings>")
            .into_bytes(),
    );
    assert!(
        analyze_template(&archive(&source), &FillOptions::default())
            .unwrap()
            .defects
            .iter()
            .any(|d| d.reason.contains("protected document"))
    );
    source.insert(
        "word/document.xml".into(),
        document(&p("{{name}}")).into_bytes(),
    );
    assert!(
        fill_template_values(
            &archive(&source),
            &map(&[("name", text("ok"))]),
            &FillOptions::default()
        )
        .is_ok()
    );
}
#[test]
fn combined_sibling_expansion_budget_is_checked_before_retaining_all_outputs() {
    let body = [
        p("{{#if a}}"),
        p("{{name}}"),
        p("{{/if}}"),
        p("{{#if b}}"),
        p("{{name}}"),
        p("{{/if}}"),
    ]
    .concat();
    let mut options = FillOptions::default();
    options.limits.max_part_bytes = 2048;
    let values = map(&[
        ("a", V::Bool(true)),
        ("b", V::Bool(true)),
        ("name", text(&"x".repeat(1100))),
    ]);
    assert!(
        fill_template_values(&doc(&body), &values, &options)
            .unwrap_err_string()
            .contains("OUTPUT_SIZE")
    );
}

#[test]
fn incoming_bookmark_links_in_other_parts_and_split_fields_are_not_broken() {
    let bookmark = "<w:p><w:bookmarkStart w:id='2' w:name='target'/><w:r><w:t>item</w:t></w:r><w:bookmarkEnd w:id='2'/></w:p>";
    for outside in [
        "<w:p><w:hyperlink w:anchor='target'><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>",
        "<w:p><w:r><w:instrText>PAGE</w:instrText></w:r><w:r><w:instrText>REF target</w:instrText></w:r></w:p>",
    ] {
        let mut source = parts(&(p("{{#each rows}}") + bookmark + &p("{{/each}}")));
        source.insert(
            "word/header1.xml".into(),
            format!("<w:hdr xmlns:w='{W}'>{outside}</w:hdr>").into_bytes(),
        );
        let analysis = analyze_template(&archive(&source), &FillOptions::default()).unwrap();
        assert!(
            analysis
                .defects
                .iter()
                .any(|d| d.reason.contains("incoming links"))
        );
        assert!(
            fill_template_values(
                &archive(&source),
                &map(&[("rows", V::Rows(vec![]))]),
                &FillOptions::default()
            )
            .is_err()
        );
    }
}

#[test]
fn complete_vertical_merge_numbering_and_media_survive_each_iteration() {
    let first = format!(
        "<w:tr><w:trPr><w:cantSplit/></w:trPr><w:tc><w:tcPr><w:gridSpan w:val='1'/><w:vMerge w:val='restart'/></w:tcPr><w:p><w:pPr><w:numPr><w:ilvl w:val='0'/><w:numId w:val='9'/></w:numPr></w:pPr><w:r><w:t>{{{{name}}}}</w:t></w:r></w:p></w:tc><w:tc>{}</w:tc></w:tr>",
        p("{{#each rows}}")
    );
    let last = format!(
        "<w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr>{}</w:tc><w:tc>{}</w:tc></w:tr>",
        p("end"),
        p("{{/each}}")
    );
    let body = table(&(first + &last));
    let original = doc(&body);
    let result = fill_template_values(
        &original,
        &map(&[(
            "rows",
            V::Rows(vec![
                map(&[("name", text("A"))]),
                map(&[("name", text("B"))]),
            ]),
        )]),
        &FillOptions::default(),
    )
    .unwrap();
    let out = unzip(result.bytes.as_ref().unwrap());
    let xml = std::str::from_utf8(&out["word/document.xml"]).unwrap();
    assert_eq!(xml.matches("<w:vMerge w:val='restart'/>").count(), 2);
    assert_eq!(xml.matches("<w:vMerge/>").count(), 2);
    assert_eq!(xml.matches("<w:numId w:val='9'/>").count(), 2);
    assert_eq!(visible(xml.as_bytes()), "AendBend");
    let before = unzip(&original);
    assert_eq!(out["word/numbering.xml"], before["word/numbering.xml"]);
    assert_eq!(
        out["word/media/unchanged.bin"],
        before["word/media/unchanged.bin"]
    );
}

#[test]
fn missing_nested_block_keeps_its_markers_and_skips_all_inner_scalar_fills() {
    let body = [
        p("{{#each rows}}"),
        p("outer {{name}}"),
        p("{{#if flag}}"),
        p("inner {{name}}"),
        p("{{/if}}"),
        p("{{/each}}"),
    ]
    .concat();
    let result = fill(
        &body,
        &map(&[(
            "rows",
            V::Rows(vec![
                map(&[("name", text("A"))]),
                map(&[("name", text("B"))]),
            ]),
        )]),
    );
    assert_eq!(
        visible(output(&result).as_bytes()),
        "outer A{{#if flag}}inner {{name}}{{/if}}outer B{{#if flag}}inner {{name}}{{/if}}"
    );
    assert_eq!(result.report.unfilled.len(), 2);
    assert!(result.report.unfilled.iter().all(|u| u.tag == "flag"));
    assert_eq!(result.report.filled.len(), 2);
}
