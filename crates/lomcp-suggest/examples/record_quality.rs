//! Explicit initial fixture recording, separate from the checking test gate.
use std::path::PathBuf;
fn main() {
    assert!(
        std::env::args().skip(1).collect::<Vec<_>>() == ["--record"],
        "explicit --record required"
    );
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/quality/cases.json");
    let mut fixture: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for case in fixture["cases"].as_array_mut().unwrap() {
        let spec = serde_json::from_value(case["document"].clone()).unwrap();
        let created = docx_template::document_create::create(&spec, &Default::default()).unwrap();
        case["template_sha256"] = docx_template::sha256(&created.bytes).into();
    }
    std::fs::write(path, serde_json::to_string_pretty(&fixture).unwrap() + "\n").unwrap();
    println!(
        "recorded 50 owned template SHA256 values; review the fixture before running the check gate"
    );
}
