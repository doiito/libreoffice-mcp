use lomcp_workspace::StorageConfig;
use serde_json::json;

fn s3() -> serde_json::Value {
    json!({"backend":"s3","endpoint":"https://s3.example.invalid","bucket":"documents-test",
        "region":"us-east-1","prefix":"deployment/docs","credentials_file":"operator-private.json"})
}
#[test]
fn storage_configuration_rejects_namespace_injection_and_insecure_defaults() {
    let config: StorageConfig = serde_json::from_value(s3()).unwrap();
    config.validate().unwrap();
    assert!(
        serde_json::from_value::<StorageConfig>(json!({"backend":"local","prefix":"ignored"}))
            .is_err()
    );
    for (field, value) in [
        ("endpoint", json!("http://localhost:9900")),
        ("endpoint", json!("https://user:secret@example.invalid")),
        ("endpoint", json!("https://example.invalid/bucket")),
        ("endpoint", json!("https://example.invalid/?key=secret")),
        ("endpoint", json!("https://example.invalid/#secret")),
        ("bucket", json!("127.0.0.1")),
        ("bucket", json!("a..b")),
        ("bucket", json!("BadBucket")),
        ("region", json!("../us")),
        ("prefix", json!("")),
        ("prefix", json!("/other")),
        ("prefix", json!("a/../b")),
        ("prefix", json!("a//b")),
        ("prefix", json!("a/%2e%2e")),
        ("prefix", json!("a\\b")),
        ("timeout_secs", json!(0)),
        ("timeout_secs", json!(121)),
    ] {
        let mut invalid = s3();
        invalid[field] = value;
        assert!(
            serde_json::from_value::<StorageConfig>(invalid.clone())
                .unwrap()
                .validate()
                .is_err(),
            "{field}: {invalid}"
        );
    }
    let mut allowed = s3();
    allowed["endpoint"] = json!("http://127.0.0.1:9900");
    allowed["allow_http"] = json!(true);
    serde_json::from_value::<StorageConfig>(allowed)
        .unwrap()
        .validate()
        .unwrap();
}
#[test]
fn storage_identity_binds_namespace_but_allows_credential_rotation() {
    let first: StorageConfig = serde_json::from_value(s3()).unwrap();
    let mut rotated = s3();
    rotated["credentials_file"] = json!("new-private-file.json");
    rotated["timeout_secs"] = json!(5);
    assert_eq!(
        first.fingerprint().unwrap(),
        serde_json::from_value::<StorageConfig>(rotated)
            .unwrap()
            .fingerprint()
            .unwrap()
    );
    for (field, value) in [
        ("endpoint", "https://another.invalid"),
        ("bucket", "other-bucket"),
        ("region", "us-west-1"),
        ("prefix", "deployment/other"),
    ] {
        let mut changed = s3();
        changed[field] = json!(value);
        assert_ne!(
            first.fingerprint().unwrap(),
            serde_json::from_value::<StorageConfig>(changed)
                .unwrap()
                .fingerprint()
                .unwrap()
        );
    }
}
