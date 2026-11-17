#[path = "../../docx-template/tests/common/mod.rs"]
mod common;
use common::*;
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn cli_rich_inline_edit_is_reopenable_and_supports_a_second_edit() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.docx");
    let output = directory.path().join("output.docx");
    let next = directory.path().join("next.docx");
    let request = directory.path().join("edit.json");
    let original = doc("<w:p><w:r><w:t>a</w:t><w:tab/><w:t>b</w:t></w:r></w:p>");
    fs::write(&source, &original).unwrap();
    let value = json!({"op":"edit","expected_input_sha256":docx_template::sha256(&original),"edits":[{"target":{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":0,"end_byte":3},"expected_text":"a\tb","replacement":"new\r\ntext","format":{"bold":false,"color":"112233"}}]});
    fs::write(&request, value.to_string()).unwrap();
    let binary = env!("CARGO_BIN_EXE_lomcp");
    let result = Command::new(binary)
        .args(["edit"])
        .arg(&source)
        .arg(&request)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["schema_version"], 2);
    let bytes = fs::read(&output).unwrap();
    let parts = unzip(&bytes);
    let xml = std::str::from_utf8(&parts["word/document.xml"]).unwrap();
    assert_eq!(visible(xml.as_bytes()), "new\ntext");
    assert!(xml.contains("112233"));
    assert!(xml.contains("<lomcpe:b ") && xml.contains("lomcpe:val=\"0\""));
    let again = json!({"op":"edit","expected_input_sha256":docx_template::sha256(&bytes),"edits":[{"target":{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":3,"end_byte":4},"expected_text":"\n","replacement":" ","format":{"italic":true}}]});
    fs::write(&request, again.to_string()).unwrap();
    let result = Command::new(binary)
        .arg("edit")
        .arg(&output)
        .arg(&request)
        .arg(&next)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        visible(&unzip(&fs::read(&next).unwrap())["word/document.xml"]),
        "new text"
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), bytes);
}

#[test]
fn cli_bookmark_snapshot_and_atomic_edit_support_dry_run_and_never_clobber() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.docx");
    let output = directory.path().join("edited.docx");
    let inventory = directory.path().join("bookmarks.jsonl");
    let request = directory.path().join("request.json");
    let options = directory.path().join("options.json");
    let original = doc(
        "<w:p><w:bookmarkStart w:id='0' w:name='case'/><w:r><w:t>原文</w:t></w:r><w:bookmarkEnd w:id='0'/></w:p>",
    );
    fs::write(&input, &original).unwrap();
    let payload = json!({"op":"edit","expected_input_sha256":docx_template::sha256(&original),"edits":[{"target":{"kind":"bookmark","part":"word/document.xml","name":"case"},"expected_text":"原文","replacement":"编辑<&>🙂"}]});
    fs::write(&request, payload.to_string()).unwrap();
    fs::write(&options, r#"{"dry_run":true}"#).unwrap();
    let binary = env!("CARGO_BIN_EXE_lomcp");
    let books = Command::new(binary)
        .arg("bookmarks")
        .arg(&input)
        .arg(&inventory)
        .output()
        .unwrap();
    assert!(books.status.success());
    let report: Value = serde_json::from_slice(&books.stdout).unwrap();
    assert_eq!(report["records"], 1);
    assert_eq!(
        report["sha256"],
        docx_template::sha256(&fs::read(&inventory).unwrap())
    );
    let dry = Command::new(binary)
        .arg("edit")
        .arg(&input)
        .arg(&request)
        .arg(&output)
        .arg("--options")
        .arg(&options)
        .output()
        .unwrap();
    assert!(dry.status.success());
    assert!(!output.exists());
    let run = Command::new(binary)
        .arg("edit")
        .arg(&input)
        .arg(&request)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let edited = fs::read(&output).unwrap();
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(report["output_sha256"], docx_template::sha256(&edited));
    let part = String::from_utf8(unzip(&edited)["word/document.xml"].clone()).unwrap();
    assert!(part.contains("编辑&lt;&amp;&gt;🙂"));
    for target in [&input, &output] {
        let denied = Command::new(binary)
            .arg("edit")
            .arg(&input)
            .arg(&request)
            .arg(target)
            .output()
            .unwrap();
        assert!(!denied.status.success());
    }
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), edited);
    let before = fs::read_dir(directory.path()).unwrap().count();
    let mut bad = payload;
    bad["expected_input_sha256"] = "0".repeat(64).into();
    fs::write(&request, bad.to_string()).unwrap();
    let failed = Command::new(binary)
        .arg("edit")
        .arg(&input)
        .arg(&request)
        .arg(directory.path().join("failure.docx"))
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let error: Value = serde_json::from_slice(&failed.stderr).unwrap();
    assert_eq!(error["code"], "DOCUMENT_CONFLICT");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), before);
}

#[test]
fn cli_atomic_block_edits_create_real_tables_and_never_overwrite_the_source_or_output() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.docx");
    let target = dir.path().join("new.docx");
    let request = dir.path().join("edit.json");
    let original = doc("<w:p><w:r><w:t>A</w:t></w:r></w:p>");
    fs::write(&source, &original).unwrap();
    let payload = json!({"op":"edit_blocks","expected_input_sha256":docx_template::sha256(&original),"edits":[{"target":{"kind":"paragraph","part":"word/document.xml","paragraph":0},"expected_text":"A","position":"after","blocks":[{"kind":"table","column_widths":[2000],"rows":[{"cells":[{"blocks":[{"kind":"paragraph","runs":[{"text":"新格<&>"}]}]}]}]}]}]});
    fs::write(&request, payload.to_string()).unwrap();
    let invoke = || {
        Command::new(env!("CARGO_BIN_EXE_lomcp"))
            .arg("edit-blocks")
            .arg(&source)
            .arg(&request)
            .arg(&target)
            .output()
            .unwrap()
    };
    let result = invoke();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(&target).unwrap();
    assert_eq!(visible(&unzip(&bytes)["word/document.xml"]), "A新格<&>");
    assert!(!invoke().status.success());
    assert_eq!(fs::read(&target).unwrap(), bytes);
    assert_eq!(fs::read(&source).unwrap(), original);
}
