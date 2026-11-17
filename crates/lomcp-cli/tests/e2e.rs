#[path = "../../docx-template/tests/common/mod.rs"]
mod common;
use common::*;
use std::{fs, process::Command};

#[test]
fn actual_cli_rich_values_native_state_and_invalid_schema_are_atomic() {
    let directory = tempfile::tempdir().unwrap();
    let template = directory.path().join("template.docx");
    let values = directory.path().join("values.json");
    let output = directory.path().join("output.docx");
    let w14 = "http://schemas.microsoft.com/office/word/2010/wordml";
    fs::write(&template,doc(&format!("<w:p><w:r><w:t>金额{{{{amount:format=#,##0.00}}}}</w:t></w:r></w:p><w:p><w:sdt><w:sdtPr><w:alias w:val='approved'/><w14:checkbox xmlns:w14='{w14}'/></w:sdtPr><w:sdtContent><w:r><w:t>☐</w:t></w:r></w:sdtContent></w:sdt></w:p>"))).unwrap();
    let command = env!("CARGO_BIN_EXE_lomcp");
    fs::write(&values,r###"{"schema_version":2,"values":{"amount":{"type":"number","value":9007199254740993.005},"approved":{"type":"bool","value":true}}}"###).unwrap();
    let run = Command::new(command)
        .arg("fill")
        .arg(&template)
        .arg(&values)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let parts = unzip(&fs::read(&output).unwrap());
    assert_eq!(
        visible(&parts["word/document.xml"]),
        "金额9,007,199,254,740,993.01☒"
    );
    let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    let doc = roxmltree::Document::parse(xml).unwrap();
    assert_eq!(
        doc.descendants()
            .find(|n| n.has_tag_name((w14, "checked")))
            .unwrap()
            .attribute((w14, "val")),
        Some("1")
    );
    for (index, invalid) in [
        r###"{"schema_version":1,"values":{"amount":{"type":"number","value":1}}}"###,
        r###"{"schema_version":3,"values":{}}"###,
        r###"{"amount":{"type":"number","value":{"$serde_json::private::Number":"1"}}}"###,
        r###"{"amount":"1","amount":"2"}"###,
    ]
    .iter()
    .enumerate()
    {
        fs::write(&values, invalid).unwrap();
        let target = directory.path().join(format!("rejected-{index}.docx"));
        let rejection = Command::new(command)
            .arg("fill")
            .arg(&template)
            .arg(&values)
            .arg(&target)
            .output()
            .unwrap();
        assert!(!rejection.status.success());
        assert!(!target.exists());
        let error: serde_json::Value = serde_json::from_slice(&rejection.stderr).unwrap();
        assert_eq!(error["code"], "INVALID_VALUE");
    }
}

#[test]
fn real_cli_analyze_fill_errors_and_dry_run() {
    let directory = tempfile::tempdir().unwrap();
    let template = directory.path().join("template.docx");
    let values = directory.path().join("values.json");
    let output = directory.path().join("output.docx");
    fs::write(
        &template,
        doc("<w:p><w:r><w:t>合同{{name}}</w:t></w:r></w:p>"),
    )
    .unwrap();
    fs::write(&values, r#"{"name":"示例<&>"}"#).unwrap();
    let command = env!("CARGO_BIN_EXE_lomcp");
    let analysis = Command::new(command)
        .arg("analyze")
        .arg(&template)
        .output()
        .unwrap();
    assert!(
        analysis.status.success(),
        "{}",
        String::from_utf8_lossy(&analysis.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&analysis.stdout).unwrap();
    assert_eq!(json["tags"][0]["name"], "name");
    let fill = Command::new(command)
        .arg("fill")
        .arg(&template)
        .arg(&values)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        fill.status.success(),
        "{}",
        String::from_utf8_lossy(&fill.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&fill.stdout).unwrap();
    assert_eq!(json["schema_version"], 2);
    assert_eq!(json["filled"][0]["provenance"], "user");
    assert_eq!(
        visible(&unzip(&fs::read(&output).unwrap())["word/document.xml"]),
        "合同示例<&>"
    );
    let unchanged = fs::read(&output).unwrap();
    let duplicate = Command::new(command)
        .arg("fill")
        .arg(&template)
        .arg(&values)
        .arg(&output)
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
    assert_eq!(fs::read(&output).unwrap(), unchanged);
    let options = directory.path().join("options.json");
    fs::write(&options, r#"{"dry_run":true}"#).unwrap();
    let dry_output = directory.path().join("dry.docx");
    let dry = Command::new(command)
        .arg("fill")
        .arg(&template)
        .arg(&values)
        .arg(&dry_output)
        .arg("--options")
        .arg(&options)
        .output()
        .unwrap();
    assert!(dry.status.success());
    assert!(!dry_output.exists());
    let unsupported = directory.path().join("unsupported.docx");
    fs::write(
        &unsupported,
        doc("<w:p><w:ins><w:r><w:t>{{name}}</w:t></w:r></w:ins></w:p>"),
    )
    .unwrap();
    let rejected_output = directory.path().join("rejected.docx");
    let rejection = Command::new(command)
        .arg("fill")
        .arg(&unsupported)
        .arg(&values)
        .arg(&rejected_output)
        .output()
        .unwrap();
    assert!(!rejection.status.success());
    let error: serde_json::Value = serde_json::from_slice(&rejection.stderr).unwrap();
    assert_eq!(error["code"], "UNSUPPORTED_TEMPLATE");
    assert!(!rejected_output.exists());
    let remaining: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !remaining.iter().any(|p| p.starts_with(".tmp")),
        "temp files leaked: {remaining:?}"
    );
}
