#[path = "../../docx-template/tests/common/mod.rs"]
mod common;
use common::*;
use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn actual_cli_information_and_jsonl_extraction_preserve_source_and_existing_targets() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.docx");
    let output = directory.path().join("content.jsonl");
    let original = doc(
        "<w:p><w:r><w:t>中文&lt;&amp;&gt;</w:t><w:tab/><w:t>next</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
    );
    fs::write(&input, &original).unwrap();
    let binary = env!("CARGO_BIN_EXE_lomcp");
    let info = Command::new(binary)
        .arg("info")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        info.status.success(),
        "{}",
        String::from_utf8_lossy(&info.stderr)
    );
    let info: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(info["format"], "docx");
    assert_eq!(info["paragraphs"], 2);
    assert_eq!(info["tables"], 1);
    let run = Command::new(binary)
        .arg("extract-text")
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    let data = fs::read(&output).unwrap();
    assert_eq!(report["size_bytes"], data.len());
    assert_eq!(report["sha256"], docx_template::sha256(&data));
    let rows: Vec<Value> = data
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(rows[0]["text"], "中文<&>\tnext");
    assert_eq!(rows[1]["text"], "cell");
    assert_eq!(rows[1]["table_path"][0]["column"], 0);
    let retry = Command::new(binary)
        .arg("extract-text")
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(!retry.status.success());
    assert_eq!(fs::read(&output).unwrap(), data);
    let overwrite_source = Command::new(binary)
        .arg("extract-text")
        .arg(&input)
        .arg(&input)
        .output()
        .unwrap();
    assert!(!overwrite_source.status.success());
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn actual_cli_extraction_dry_run_and_invalid_document_do_not_publish() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.docx");
    let output = directory.path().join("not-created.jsonl");
    let options = directory.path().join("options.json");
    fs::write(&input, doc("<w:p/>")).unwrap();
    fs::write(&options, r#"{"dry_run":true}"#).unwrap();
    let binary = env!("CARGO_BIN_EXE_lomcp");
    let run = Command::new(binary)
        .arg("extract-text")
        .arg(&input)
        .arg(&output)
        .arg("--options")
        .arg(&options)
        .output()
        .unwrap();
    assert!(run.status.success());
    assert!(!output.exists());
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(report["dry_run"], true);
    fs::write(&input, doc("<w:altChunk/>")).unwrap();
    let run = Command::new(binary)
        .arg("extract-text")
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(!output.exists());
    let error: Value = serde_json::from_slice(&run.stderr).unwrap();
    assert_eq!(error["code"], "EXTRACTION_UNSUPPORTED");
}
