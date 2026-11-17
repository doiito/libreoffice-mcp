mod common;
use common::*;
use docx_template::{
    FillOptions, TemplateValue, ValuesRequest, fill_template_values, parse_values_json,
};
use std::collections::BTreeMap;

#[test]
fn nested_rows_preserve_exact_numbers_and_rich_scalar_values() {
    let input = br#"{"rows":{"type":"rows","value":[{"name":"outer","items":{"type":"rows","value":[{"amount":{"type":"number","value":9007199254740993.005},"lines":{"type":"text_lines","value":["a","b"]}}]}}]}}"#;
    let parsed = parse_values_json(input).unwrap();
    let encoded = serde_json::to_string(&parsed).unwrap();
    assert!(encoded.contains("9007199254740993.005"));
    assert_eq!(parse_values_json(encoded.as_bytes()).unwrap(), parsed);
}

#[test]
fn duplicate_keys_are_rejected_at_every_row_depth() {
    for text in [
        r#"{"rows":{"type":"rows","value":[{"name":"a","name":"b"}]}}"#,
        r#"{"rows":{"type":"rows","value":[{"child":{"type":"rows","value":[{"x":"a","x":"b"}]}}]}}"#,
        r#"{"rows":{"type":"rows","value":[{"x":{"type":"bool","value":true,"value":false}}]}}"#,
    ] {
        assert!(parse_values_json(text.as_bytes()).is_err());
    }
}

#[test]
fn deep_raw_rows_are_rejected_before_recursive_typed_decoding() {
    let mut value = r#"{"type":"rows","value":[]}"#.to_owned();
    for _ in 0..60 {
        value = format!(r#"{{"type":"rows","value":[{{"inner":{value}}}]}}"#);
    }
    assert!(parse_values_json(format!(r#"{{"rows":{value}}}"#).as_bytes()).is_err());
    let three = r#"{"rows":{"type":"rows","value":[{"inner":{"type":"rows","value":[{"inner":{"type":"rows","value":[]}}]}}]}}"#;
    assert!(parse_values_json(three.as_bytes()).is_err());
}

#[test]
fn quoted_json_braces_and_escapes_do_not_count_as_nested_rows() {
    let text = "{{[[[[[[[[[[[ \\\" quoted text ]]]]]]]]]]]]";
    let raw = serde_json::json!({"rows":{"type":"rows","value":[{"text":text}]}}).to_string();
    let values = parse_values_json(raw.as_bytes()).unwrap();
    let TemplateValue::Rows(rows) = &values["rows"] else {
        panic!()
    };
    assert_eq!(rows[0]["text"], TemplateValue::Text(text.into()));
}

#[test]
fn rows_require_object_items_valid_names_and_no_scalar_format_properties() {
    for value in [
        r#"{"type":"rows","value":"x"}"#,
        r#"{"type":"rows","value":["x"]}"#,
        r#"{"type":"rows","value":[{"bad-name":"x"}]}"#,
        r#"{"type":"rows","value":[],"format":"yyyy"}"#,
        r#"{"type":"rows","value":[{"bad":{"type":"date","value":"2025-02-30"}}]}"#,
    ] {
        assert!(parse_values_json(format!(r#"{{"rows":{value}}}"#).as_bytes()).is_err());
    }
}

#[test]
fn row_count_is_bounded_while_decoding() {
    let array = std::iter::repeat_n("{}", 10_001)
        .collect::<Vec<_>>()
        .join(",");
    let text = format!(r#"{{"rows":{{"type":"rows","value":[{array}]}}}}"#);
    assert!(parse_values_json(text.as_bytes()).is_err());
}

#[test]
fn request_and_defaults_share_one_total_row_budget_even_when_unused() {
    let values = BTreeMap::from([(
        "a".into(),
        TemplateValue::Rows(vec![BTreeMap::new(); 6_000]),
    )]);
    let options = FillOptions {
        default_values: BTreeMap::from([(
            "b".into(),
            TemplateValue::Rows(vec![BTreeMap::new(); 6_000]),
        )]),
        ..FillOptions::default()
    };
    let error = fill_template_values(&doc(&p("plain")), &values, &options)
        .err()
        .unwrap();
    assert!(error.to_string().contains("total row budget"));
}
fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

#[test]
fn legacy_string_envelope_does_not_silently_accept_rows() {
    let value = r#"{"schema_version":1,"values":{"rows":{"type":"rows","value":[]}}}"#;
    assert!(serde_json::from_str::<ValuesRequest>(value).is_err());
    assert!(serde_json::from_str::<ValuesRequest>(&value.replacen(":1,", ":2,", 1)).is_ok());
}
