mod common;
use common::*;
use docx_template::{
    FillOptions,
    blocks::{self, BlockKind, BlockLayout},
};

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{}</w:t></w:r></w:p>", escape(text))
}
fn cell(text: &str, props: &str) -> String {
    format!("<w:tc><w:tcPr>{props}</w:tcPr>{}</w:tc>", p(text))
}
fn row(left: &str, right: &str, merge: &str) -> String {
    format!(
        "<w:tr><w:trPr/><w:tc><w:tcPr>{merge}</w:tcPr>{}</w:tc>{}</w:tr>",
        p(left),
        cell(right, "")
    )
}
fn table(rows: &str) -> String {
    format!(
        "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"1000\"/><w:gridCol w:w=\"2000\"/></w:tblGrid>{rows}</w:tbl>"
    )
}
fn inspect(body: &str) -> blocks::BlockAnalysis {
    blocks::analyze_template(&doc(body), &FillOptions::default()).unwrap()
}
fn bad(body: &str, reason: &str) {
    let result = inspect(body);
    assert!(
        result.defects.iter().any(|d| d.reason.contains(reason)),
        "{reason}: {:?}",
        result.defects
    );
}

#[test]
fn paragraph_blocks_report_original_positions_and_two_level_scope() {
    let body = [
        p("{{#each rows}}"),
        p("{{#if !enabled}}"),
        p("{{name}}"),
        p("{{/if}}"),
        p("{{/each}}"),
    ]
    .concat();
    let result = inspect(&body);
    assert!(result.defects.is_empty(), "{:?}", result.defects);
    assert_eq!(result.blocks.len(), 2);
    let outer = &result.blocks[0];
    assert_eq!(
        (outer.kind, outer.layout, outer.depth),
        (BlockKind::Each, BlockLayout::Paragraphs, 1)
    );
    assert_eq!(
        (outer.start_paragraph_index, outer.end_paragraph_index),
        (1, 5)
    );
    assert_eq!(result.blocks[1].name, "enabled");
    assert!(result.blocks[1].inverted);
    assert_eq!(result.blocks[1].depth, 2);
}

#[test]
fn row_interval_includes_first_last_rows_and_other_cell_data() {
    let body = table(
        &[
            row("first {{name}}", "{{#each rows}}", ""),
            row("middle", "data", ""),
            row("last", "{{/each}}", ""),
        ]
        .concat(),
    );
    let data = doc(&body);
    let result = blocks::analyze_template(&data, &FillOptions::default()).unwrap();
    assert!(result.defects.is_empty(), "{:?}", result.defects);
    let block = &result.blocks[0];
    assert_eq!(block.layout, BlockLayout::Rows);
    let source = unzip(&data);
    let source = std::str::from_utf8(&source["word/document.xml"]).unwrap();
    let region = &source[block.original_range.0..block.original_range.1];
    assert_eq!(region.matches("<w:tr>").count(), 3);
    assert!(region.contains("first {{name}}") && region.contains("last"));
}

#[test]
fn complete_vertical_merge_group_is_allowed() {
    let body = table(
        &[
            row("first", "{{#each rows}}", "<w:vMerge w:val=\"restart\"/>"),
            row("last", "{{/each}}", "<w:vMerge/>"),
        ]
        .concat(),
    );
    assert!(inspect(&body).defects.is_empty());
}

#[test]
fn vertical_merge_cannot_be_cut_at_either_interval_edge() {
    let above = table(
        &[
            row("outside", "static", "<w:vMerge w:val=\"restart\"/>"),
            row("first", "{{#each rows}}", "<w:vMerge/>"),
            row("last", "{{/each}}", "<w:vMerge/>"),
        ]
        .concat(),
    );
    bad(&above, "cuts a vertical merge");
    let below = table(
        &[
            row("first", "{{#each rows}}", "<w:vMerge w:val=\"restart\"/>"),
            row("last", "{{/each}}", "<w:vMerge/>"),
            row("outside", "static", "<w:vMerge/>"),
        ]
        .concat(),
    );
    bad(&below, "cuts a vertical merge");
}

#[test]
fn grid_span_and_vertical_continuation_must_match_columns() {
    let first = format!(
        "<w:tr>{}</w:tr>",
        cell(
            "{{#each rows}}",
            "<w:gridSpan w:val=\"2\"/><w:vMerge w:val=\"restart\"/>"
        )
    );
    let end = row("last", "{{/each}}", "<w:vMerge/>");
    bad(&table(&(first + &end)), "previous grid columns");
    let oversized = format!(
        "<w:tr>{}</w:tr>",
        cell("{{#each rows}}", "<w:gridSpan w:val=\"3\"/>")
    );
    bad(
        &table(&(oversized + &row("last", "{{/each}}", ""))),
        "gridSpan exceeds",
    );
}

#[test]
fn crossing_containers_and_wrong_endings_are_rejected() {
    bad(
        &table(&row("{{#if enabled}}", "{{/if}}", "")),
        "no closing marker",
    );
    bad(&(p("{{#each rows}}") + &p("{{/if}}")), "kind/layout/order");
    bad(
        &table(&row("{{#each rows}}", "{{/each}}", "")),
        "kind/layout/order",
    );
}

#[test]
fn third_level_and_identical_row_scopes_are_rejected() {
    let nested = [
        p("{{#if a}}"),
        p("{{#if b}}"),
        p("{{#if c}}"),
        p("{{/if}}"),
        p("{{/if}}"),
        p("{{/if}}"),
    ]
    .concat();
    bad(&nested, "depth two");
    let overlapping = table(
        &[
            row("{{#each a}}", "{{#each b}}", ""),
            row("{{/each}}", "{{/each}}", ""),
        ]
        .concat(),
    );
    bad(&overlapping, "strict containment");
}

#[test]
fn markers_support_split_runs_and_custom_delimiters() {
    let body = "<w:p><w:r><w:t>[[#ea</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>ch 客户.清单]]</w:t></w:r></w:p>".to_owned() + &p("[[/each]]");
    let options = FillOptions {
        open_delimiter: "[[".into(),
        close_delimiter: "]]".into(),
        ..FillOptions::default()
    };
    let result = blocks::analyze_template(&doc(&body), &options).unwrap();
    assert!(result.defects.is_empty(), "{:?}", result.defects);
    assert_eq!(result.blocks[0].name, "客户.清单");
}

#[test]
fn inline_and_wrapped_markers_never_become_safe_boundaries() {
    bad(
        &(p("prefix {{#each rows}}") + &p("{{/each}}")),
        "exclusively",
    );
    bad(
        "<w:p><w:hyperlink><w:r><w:t>{{#each rows}}</w:t></w:r></w:hyperlink></w:p>",
        "ordinary paragraph",
    );
    bad(&(p("{{#rows}}") + &p("{{/rows}}")), "unknown block syntax");
}

#[test]
fn sections_and_cross_boundary_bookmarks_are_rejected() {
    bad(
        &[
            p("{{#each rows}}"),
            "<w:p><w:pPr><w:sectPr/></w:pPr></w:p>".into(),
            p("{{/each}}"),
        ]
        .concat(),
        "section properties",
    );
    let bookmark =
        "<w:p><w:bookmarkStart w:id=\"1\" w:name=\"跨边界\"/><w:r><w:t>outside</w:t></w:r></w:p>";
    let end = "<w:p><w:bookmarkEnd w:id=\"1\"/></w:p>";
    bad(
        &(bookmark.to_owned() + &p("{{#each rows}}") + end + &p("{{/each}}")),
        "crosses a block boundary",
    );
    let complete = p("{{#each rows}}") + bookmark + end + &p("{{/each}}");
    assert!(inspect(&complete).defects.is_empty());
}

#[test]
fn sdt_clone_must_be_completely_in_a_cell() {
    let control =
        "<w:sdt><w:sdtPr><w:id w:val=\"1\"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>";
    bad(
        &(p("{{#each rows}}") + control + &p("{{/each}}")),
        "SDT must be wholly inside",
    );
    let rows = format!(
        "<w:tr>{}<w:tc><w:tcPr/>{control}</w:tc></w:tr>{}",
        cell("{{#each rows}}", ""),
        row("{{/each}}", "last", "")
    );
    assert!(inspect(&table(&rows)).defects.is_empty());
}

#[test]
fn marker_count_is_bounded_before_large_analysis_allocation() {
    let body = [p("{{#if a}}"), p("{{/if}}"), p("{{#if b}}"), p("{{/if}}")].concat();
    let mut options = FillOptions::default();
    options.limits.max_tag_occurrences = 3;
    let error = blocks::analyze_template(&doc(&body), &options)
        .err()
        .unwrap();
    assert!(error.to_string().contains("TAG_LIMIT"));
}

#[test]
fn duplicate_merge_or_grid_properties_are_ambiguous_and_rejected() {
    let rows = [
        row(
            "first",
            "{{#each rows}}",
            "<w:vMerge w:val='restart'/><w:vMerge/>",
        ),
        row("last", "{{/each}}", ""),
    ]
    .concat();
    bad(&table(&rows), "ambiguous duplicate");
}

#[test]
fn invalid_deep_graph_never_materializes_quadratic_lexical_scopes() {
    let mut body = p("{{#each outer}}");
    for _ in 0..96 {
        body += &p("{{#each inner}}");
    }
    body += &p("{{name}}");
    for _ in 0..97 {
        body += &p("{{/each}}");
    }
    let result = docx_template::analyze_template(&doc(&body), &FillOptions::default()).unwrap();
    assert!(
        result
            .defects
            .iter()
            .any(|d| d.reason.contains("depth two"))
    );
    assert!(
        result
            .tags
            .iter()
            .all(|t| t.block.is_none() && t.scopes.is_empty())
    );
}
