//! Compare compiled Rust serializers and limits with the catalogue generated
//! from the actual locked Go declarations. This gate must evolve with both.
use lo_bridge::document::*;
use lomcp_workspace::Digest;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn catalogue() -> Value {
    serde_json::from_str(include_str!(
        "../../../docs/contracts/sandbox-document-v1.catalog.json"
    ))
    .unwrap()
}
fn fields(value: impl Serialize) -> BTreeSet<String> {
    serde_json::to_value(value)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}
fn go_fields(name: &str) -> BTreeSet<String> {
    catalogue()["declarations"][name]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["field"].as_str().unwrap().to_owned())
        .collect()
}
#[test]
fn rust_limits_and_protocol_match_authoritative_go_declarations() {
    let constants = &catalogue()["constants"];
    for (name, value) in [
        ("documentInputFileLimit", INPUT_FILE_LIMIT),
        ("documentInputTotalLimit", INPUT_TOTAL_LIMIT),
        ("documentFileLimit", OUTPUT_TOTAL_LIMIT),
        ("documentChunkLimit", CHUNK_LIMIT),
        ("documentHeaderLimit", JSON_LIMIT as u64),
    ] {
        assert_eq!(constants[name].as_u64().unwrap(), value, "{name}");
    }
    assert_eq!(constants["documentRequestProtocol"], PROTOCOL);
    assert_eq!(constants["DocumentContentType"], CONTENT_TYPE);
    assert_eq!(constants["DocumentBrokerHeader"], BROKER_HEADER);
    assert_eq!(constants["DocumentTenantHeader"], TENANT_HEADER);
}
#[test]
fn request_and_policy_serializers_match_go_and_exclude_forbidden_inline_files() {
    let digest = Digest::of(b"hash");
    let file = File {
        path: "input.docx".into(),
        size_bytes: 1,
        sha256: digest.clone(),
    };
    let output = Output {
        path: "output.pdf".into(),
        max_bytes: 1,
    };
    let run = Run {
        entrypoint: "/lo".into(),
        backend: "firecracker-linux".into(),
        artifact_manifest_sha256: digest.clone(),
        args: vec!["convert".into()],
        environment: std::collections::BTreeMap::from([("LANG".into(), "C.UTF-8".into())]),
        cwd: "/workspace".into(),
        stdin: Some(vec![0, 255]),
        memory_mib: 512,
        vcpus: 1,
        timeout_ms: 1000,
        network: "none".into(),
    };
    let request = Request {
        protocol: PROTOCOL.into(),
        broker_id: digest.clone(),
        tenant_scope: digest.clone(),
        idempotency_key: Key::parse("key").unwrap(),
        runtime_revision: digest.clone(),
        run: run.clone(),
        inputs: vec![file.clone()],
        outputs: vec![output.clone()],
    };
    assert_eq!(fields(&request), go_fields("DocumentRequest"));
    let mut allowed = go_fields("RunRequest");
    assert!(allowed.remove("input_files"));
    assert_eq!(fields(run), allowed);
    let encoded = serde_json::to_value(&request.run).unwrap();
    assert_eq!(encoded["stdin"], "AP8=");
    assert_eq!(encoded["environment"]["LANG"], "C.UTF-8");
    assert_eq!(encoded["cwd"], "/workspace");
    let decoded: Run = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.stdin, Some(vec![0, 255]));
    let mut nil_stdin = decoded;
    nil_stdin.stdin = None;
    assert!(serde_json::to_value(nil_stdin).unwrap()["stdin"].is_null());
    assert_eq!(fields(file), go_fields("DocumentFile"));
    assert_eq!(fields(output), go_fields("DocumentOutputSpec"));
    let policy = Policy {
        protocol: PROTOCOL.into(),
        broker_id: digest.clone(),
        tenant_scope: digest.clone(),
        backend: "firecracker-linux".into(),
        runtime_revision: digest,
        max_input_file_bytes: INPUT_FILE_LIMIT,
        max_input_total_bytes: INPUT_TOTAL_LIMIT,
        max_output_total_bytes: OUTPUT_TOTAL_LIMIT,
        max_chunk_bytes: CHUNK_LIMIT,
        max_concurrent: 2,
    };
    assert_eq!(fields(policy), go_fields("DocumentPolicy"));
    let mut invalid = serde_json::to_value(request).unwrap();
    invalid["run"]["input_files"] = json!([]);
    assert!(serde_json::from_value::<Request>(invalid).is_err());
}
#[test]
fn all_valid_status_variants_cover_exact_go_public_fields() {
    let hash = Digest::of(b"hash");
    let success = json!({"idempotency_sha256":hash,"broker_id":hash,"tenant_scope":hash,"id":"0123456789abcdef01234567","state":"succeeded","request_sha256":hash,"runtime_revision":hash,
        "created_at":"2026-10-29T12:00:00Z","completed_at":"2026-10-29T12:00:01Z","cleanup_confirmed":true,"cancel_requested":false,"duration_ms":1,
        "files":[{"path":"output.pdf","size_bytes":1,"sha256":hash}]});
    let fence = json!({"idempotency_sha256":hash,"broker_id":hash,"tenant_scope":hash,"id":"0123456789abcdef01234567","state":"cancelled","request_sha256":"","runtime_revision":hash,
        "created_at":"2026-10-29T12:00:00Z","completed_at":"2026-10-29T12:00:01Z","cleanup_confirmed":true,"cancel_requested":true,"duration_ms":0,
        "submission_fenced":true,"code":"SUBMISSION_CANCELLED"});
    let mut all = BTreeSet::new();
    for value in [success, fence] {
        let status: Status = serde_json::from_value(value).unwrap();
        status.validate().unwrap();
        all.extend(fields(status));
    }
    assert_eq!(all, go_fields("DocumentStatus"));
}

#[test]
fn capability_report_and_nested_models_match_current_go_fields() {
    fn sample(name: &str) -> Value {
        let mut object = serde_json::Map::new();
        for row in catalogue()["declarations"][name].as_array().unwrap() {
            let value = match row["go_type"].as_str().unwrap() {
                "string" => json!(""),
                "bool" => json!(false),
                "int" => json!(1),
                "[]string" => json!([]),
                "[]byte" => json!(""),
                "map[string]string" => json!({}),
                other if other.starts_with('*') => json!({}),
                other => sample(other),
            };
            object.insert(row["field"].as_str().unwrap().to_owned(), value);
        }
        Value::Object(object)
    }
    let report: Capabilities = serde_json::from_value(sample("CapabilityReport")).unwrap();
    assert_eq!(fields(&report), go_fields("CapabilityReport"));
    assert_eq!(fields(&report.features), go_fields("CapabilityFeatures"));
    assert_eq!(fields(&report.limits), go_fields("CapabilityLimits"));
}
