#[path = "common/mod.rs"]
mod common;
use common::*;
use docx_template::{
    FillOptions, Provenance, TemplateValue, fill_template_values, fill_template_values_with_llm,
};
use std::collections::BTreeMap;

fn text(value: &str) -> TemplateValue {
    TemplateValue::Text(value.into())
}

#[test]
fn trusted_text_frame_records_llm_and_respects_explicit_default_precedence() {
    let input = doc("<w:p><w:r><w:t>{{llm_only}}|{{by_default}}|{{by_user}}</w:t></w:r></w:p>");
    let llm = BTreeMap::from([
        ("llm_only".into(), text("model-a")),
        ("by_default".into(), text("model-b")),
        ("by_user".into(), text("model-c")),
    ]);
    let mut options = FillOptions::default();
    options
        .default_values
        .insert("by_default".into(), text("operator"));
    let values = BTreeMap::from([("by_user".into(), text("explicit"))]);
    let output = fill_template_values_with_llm(&input, &values, &llm, &options).unwrap();
    let sources: BTreeMap<_, _> = output
        .report
        .filled
        .iter()
        .map(|fill| (fill.tag.as_str(), fill.provenance))
        .collect();
    assert_eq!(sources["llm_only"], Provenance::Llm);
    assert_eq!(sources["by_default"], Provenance::Default);
    assert_eq!(sources["by_user"], Provenance::User);
    assert_eq!(
        output.report.provenance_summary,
        BTreeMap::from([
            (Provenance::User, 1),
            (Provenance::Default, 1),
            (Provenance::Llm, 1),
        ])
    );
    assert_eq!(
        visible(&unzip(&output.bytes.unwrap())["word/document.xml"]),
        "model-a|operator|explicit"
    );
}

#[test]
fn ordinary_api_never_reports_llm_and_trusted_frame_rejects_rich_values() {
    let input = doc("<w:p><w:r><w:t>{{value}}</w:t></w:r></w:p>");
    let ordinary = fill_template_values(
        &input,
        &BTreeMap::from([("value".into(), text("ordinary"))]),
        &FillOptions::default(),
    )
    .unwrap();
    assert_eq!(ordinary.report.filled[0].provenance, Provenance::User);

    let llm = BTreeMap::from([("value".into(), TemplateValue::Bool(true))]);
    assert!(
        fill_template_values_with_llm(&input, &BTreeMap::new(), &llm, &FillOptions::default())
            .is_err()
    );
}
