#![cfg(unix)]
#[path = "../../docx-template/tests/common/mod.rs"]
mod common;
use common::*;
use docx_template::FillOptions;
use lomcp_job_store::{
    AuditBodyState, AuditOutcome, AuditReceiptSource, CanonicalJson, JobState, Operation,
    PrivateAuditEvaluation, PrivateAuditPrompt, PrivateAuditReceipt, PrivateReceiptMetadata,
    StorePolicy, SuggestionCallRequest, SuggestionFillDecision, SuggestionFillMode,
    SuggestionUsage, SystemClock,
};
use lomcp_runtime::{NativeSubmission, Runtime, SuggestedFillSubmission};
use lomcp_suggest::Policy;
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc, time::Duration};

fn request(tenant: &TenantId, operation: Operation, key: &str) -> NativeSubmission {
    NativeSubmission {
        tenant: tenant.clone(),
        operation,
        template: "contract.docx".into(),
        options: FillOptions::default(),
        values_json: r#"{"name":"真实作业<&>"}"#.into(),
        idempotency_key: Some(key.into()),
        timeout: Duration::from_secs(10),
    }
}
fn config(path: &std::path::Path) -> lomcp_config::Config {
    let mut config = lomcp_config::Config::default();
    // macOS commonly exposes TMPDIR through /var -> /private/var. Resolve the
    // operator-controlled test parent before exercising no-follow storage.
    config.workspace.root = path.canonicalize().unwrap().join("private");
    config.server.max_concurrency = 2;
    config
}
fn put_input(config: &lomcp_config::Config, tenant: &TenantId) {
    let input = config
        .workspace
        .root
        .join("tenants")
        .join(tenant.as_str())
        .join("inbox/contract.docx");
    fs::write(&input, doc("<w:p><w:r><w:t>合同{{name}}</w:t></w:r></w:p>")).unwrap();
    fs::set_permissions(input, fs::Permissions::from_mode(0o600)).unwrap();
}
async fn terminal(
    runtime: &Runtime,
    tenant: &TenantId,
    job: &lomcp_job_store::JobId,
) -> lomcp_job_store::JobView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let view = runtime.store().get(tenant, job).unwrap();
        if !matches!(view.state, JobState::Queued | JobState::Running) {
            return view;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn actual_engine_queue_dedupe_durable_artifact_and_restart() {
    let directory = tempfile::tempdir().unwrap();
    let config = config(directory.path());
    let tenant = TenantId::parse("agent").unwrap();
    let other = TenantId::parse("other").unwrap();
    let runtime = Runtime::open(&config, PathBuf::from(env!("CARGO_BIN_EXE_lomcp"))).unwrap();
    runtime.workspace().tenant(&tenant).unwrap();
    put_input(&config, &tenant);
    let analysis = runtime
        .submit(request(&tenant, Operation::Analyze, "analysis-1"))
        .await
        .unwrap();
    let view = terminal(&runtime, &tenant, &analysis.id).await;
    assert_eq!(view.state, JobState::Succeeded, "{:?}", view.error_code);
    let analysis_json: serde_json::Value =
        serde_json::from_str(view.result.unwrap().as_str()).unwrap();
    assert_eq!(
        analysis_json["analysis"]["engine_revision"],
        lomcp_runtime::ENGINE_REVISION
    );
    let first = runtime
        .submit(request(&tenant, Operation::Fill, "fill-1"))
        .await
        .unwrap();
    let duplicate = runtime
        .submit(request(&tenant, Operation::Fill, "fill-1"))
        .await
        .unwrap();
    assert_eq!(first.id, duplicate.id);
    assert!(duplicate.reused);
    let view = terminal(&runtime, &tenant, &first.id).await;
    assert_eq!(view.state, JobState::Succeeded, "{:?}", view.error_code);
    assert!(
        runtime
            .store()
            .status(&tenant, &first.id)
            .unwrap()
            .result
            .is_none()
    );
    assert!(runtime.store().get(&other, &first.id).is_err());
    let artifact = runtime.store().artifact(&tenant, &first.id).unwrap();
    assert!(
        runtime
            .store()
            .artifact_by_id(&other, &artifact.id)
            .is_err()
    );
    let bytes = runtime
        .workspace()
        .tenant(&tenant)
        .unwrap()
        .read_artifact(
            &artifact.id,
            &artifact.digest,
            lomcp_runtime::MAX_OUTPUT_BYTES,
        )
        .unwrap();
    assert_eq!(
        visible(&unzip(&bytes)["word/document.xml"]),
        "合同真实作业<&>"
    );
    let json: serde_json::Value = serde_json::from_str(view.result.unwrap().as_str()).unwrap();
    assert_eq!(json["summary"]["filled_count"], 1);
    assert_eq!(json["artifact"]["sha256"], artifact.digest.as_str());
    let page = runtime.store().list_jobs(&tenant, None, 1).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(
        runtime
            .store()
            .list_jobs(&tenant, Some(&page[0]), 1)
            .unwrap()
            .len(),
        1
    );
    assert!(
        runtime
            .store()
            .list_jobs(&other, None, 100)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        runtime
            .store()
            .list_templates(&tenant, None, 100)
            .unwrap()
            .len(),
        1
    );
    runtime.close().await.unwrap();
    drop(runtime);
    let reopened = Runtime::open(&config, PathBuf::from(env!("CARGO_BIN_EXE_lomcp"))).unwrap();
    assert_eq!(
        reopened.store().get(&tenant, &first.id).unwrap().state,
        JobState::Succeeded
    );
    let recovered = reopened
        .submit(request(&tenant, Operation::Fill, "fill-1"))
        .await
        .unwrap();
    assert!(recovered.reused);
    assert_eq!(recovered.id, first.id);
    reopened.close().await.unwrap();
}

fn prepare_private_preview(
    config: &lomcp_config::Config,
    tenant: &TenantId,
    template: &[u8],
    policy: &Policy,
) -> (lomcp_job_store::JobId, Digest) {
    let workspace = Arc::new(Workspace::open(&config.workspace.root).unwrap());
    let store = lomcp_job_store::JobStore::open(
        workspace.clone(),
        StorePolicy {
            artifact_ttl_ms: i64::from(config.workspace.artifact_retention_days) * 86_400_000,
            ..Default::default()
        },
        Arc::new(SystemClock),
    )
    .unwrap();
    let alias = InboxName::parse("suggested.docx").unwrap();
    let input = store
        .import_template(
            tenant,
            &alias,
            template,
            config.workspace.max_upload_mb * 1024 * 1024,
        )
        .unwrap();
    let preview = store
        .enqueue(lomcp_job_store::Submission {
            tenant: tenant.clone(),
            operation: Operation::Fill,
            input_digest: input.clone(),
            engine_revision: Digest::parse(lomcp_runtime::ENGINE_REVISION).unwrap(),
            context: CanonicalJson::parse("{\"schema\":\"suggestion-preview/v1\"}").unwrap(),
            body: CanonicalJson::parse("{}").unwrap(),
            idempotency_key: None,
            reserve_bytes: 0,
            timeout_ms: 300_000,
        })
        .unwrap();
    let lease = store.claim().unwrap().unwrap();
    let request = Digest::of(b"runtime suggestion request");
    let prompt = serde_json::to_vec(&serde_json::json!({
        "schema":"suggestion-audit-prompt/v1",
        "request_digest":request.as_str(),
        "prompt_version":"1.0.0",
        "prompt_sha256":Digest::of(b"prompt asset").as_str(),
        "system":"rules",
        "user":"private runtime value",
        "response_schema":{},
        "limits":{}
    }))
    .unwrap();
    let reservation = store
        .reserve_audited_suggestion_call(
            &lease,
            Default::default(),
            SuggestionCallRequest {
                execution_digest: Digest::of(b"runtime suggestion execution"),
                request_digest: request.clone(),
                batch: 0,
                attempt: 1,
                reserved_tokens: 100,
            },
            Default::default(),
            PrivateAuditPrompt::from_semantic_json(&prompt).unwrap(),
        )
        .unwrap();
    let sent = store.mark_suggestion_sent(reservation).unwrap();
    store
        .settle_suggestion_call(
            &sent,
            SuggestionUsage {
                input_tokens: 10,
                output_tokens: 10,
            },
        )
        .unwrap();
    let receipt = PrivateAuditReceipt::new(
        request,
        PrivateReceiptMetadata {
            source: AuditReceiptSource::HttpJson,
            status: Some(200),
            body_state: AuditBodyState::Complete,
            missing_reason: None,
            outcome: AuditOutcome::Success,
        },
        Some(br#"{"response":"private runtime value"}"#),
        Some(r#"{"values":{"name":"模型采用值"}}"#.as_bytes()),
    )
    .unwrap();
    let evaluation = PrivateAuditEvaluation::from_json(
        &serde_json::to_vec(&serde_json::json!({
            "schema":"suggestion-policy-evaluation/v1",
            "policy_revision":lomcp_suggest::POLICY_REVISION,
            "policy_sha256":policy.identity_digest(),
            "component_sha256":lomcp_suggest::COMPONENT_BUILD_SHA256,
            "suggestions":[{
                "tag":"name","value":"模型采用值","evidence":"source","grade":"explicit",
                "high_risk":false,"confirmation_required":false,"automatic_eligible":true,
                "reason":"current policy"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    store
        .persist_private_suggestion_receipt(&sent, &receipt, Some(&evaluation))
        .unwrap();
    store
        .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None)
        .unwrap();
    drop(store);
    drop(workspace);
    (preview.id, input)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn audited_suggestion_fill_uses_llm_provenance_and_never_changes_shared_template() {
    let directory = tempfile::tempdir().unwrap();
    let config = config(directory.path());
    let tenant = TenantId::parse("suggested-agent").unwrap();
    let template = doc("<w:p><w:r><w:t>合同{{name}}</w:t></w:r></w:p>");
    let policy = Arc::new(Policy::new(&[], false).unwrap());
    let (preview, template_digest) = prepare_private_preview(&config, &tenant, &template, &policy);
    let runtime = Runtime::open(&config, PathBuf::from(env!("CARGO_BIN_EXE_lomcp"))).unwrap();
    let suggested = |key: &str| SuggestedFillSubmission {
        submission: NativeSubmission {
            tenant: tenant.clone(),
            operation: Operation::Fill,
            template: "suggested.docx".into(),
            options: FillOptions::default(),
            values_json: "{}".into(),
            idempotency_key: Some(key.into()),
            timeout: Duration::from_secs(10),
        },
        preview_job: preview.clone(),
        mode: SuggestionFillMode::Automatic,
        decisions: vec![SuggestionFillDecision::new("name", "模型采用值").unwrap()],
        policy: policy.clone(),
        audit: Default::default(),
    };
    let first = runtime
        .submit_suggested_fill(suggested("suggested-fill"))
        .await
        .unwrap();
    let duplicate = runtime
        .submit_suggested_fill(suggested("suggested-fill"))
        .await
        .unwrap();
    assert!(duplicate.reused && duplicate.id == first.id);
    let view = terminal(&runtime, &tenant, &first.id).await;
    assert_eq!(view.state, JobState::Succeeded, "{:?}", view.error_code);
    let result: serde_json::Value = serde_json::from_str(view.result.unwrap().as_str()).unwrap();
    assert_eq!(result["report"]["filled"][0]["provenance"], "llm");
    assert_eq!(result["report"]["prompt_version"], "1.0.0");
    assert_eq!(result["report"]["job_id"], first.id.as_str());
    let artifact = runtime.store().artifact(&tenant, &first.id).unwrap();
    let tenant_files = runtime.workspace().tenant(&tenant).unwrap();
    let output = tenant_files
        .read_artifact(
            &artifact.id,
            &artifact.digest,
            lomcp_runtime::MAX_OUTPUT_BYTES,
        )
        .unwrap();
    assert_eq!(
        visible(&unzip(&output)["word/document.xml"]),
        "合同模型采用值"
    );
    let shared = tenant_files
        .read_cas(
            &template_digest,
            config.workspace.max_upload_mb * 1024 * 1024,
        )
        .unwrap();
    assert_eq!(shared, template);
    runtime.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_and_running_cancel_close_reaps_before_workspace_unlocks() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = config(directory.path());
    config.server.max_concurrency = 1;
    let binary = directory.path().join("hanging-worker");
    let pid_file = directory.path().join("pid");
    fs::write(
        &binary,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 120\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime::open(&config, binary).unwrap();
    let tenant = TenantId::parse("agent").unwrap();
    runtime.workspace().tenant(&tenant).unwrap();
    put_input(&config, &tenant);
    let running = runtime
        .submit(request(&tenant, Operation::Fill, "running"))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !pid_file.exists() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid as i32).unwrap();
    assert!(rustix::process::test_kill_process(pid).is_ok());
    let queued = runtime
        .submit(request(&tenant, Operation::Fill, "queued"))
        .await
        .unwrap();
    assert_eq!(
        runtime.store().cancel(&tenant, &queued.id).unwrap(),
        JobState::Cancelled
    );
    assert_eq!(
        runtime.store().cancel(&tenant, &running.id).unwrap(),
        JobState::Cancelled
    );
    runtime.close().await.unwrap();
    assert_eq!(
        rustix::process::test_kill_process(pid),
        Err(rustix::io::Errno::SRCH)
    );
    assert!(runtime.store().artifact(&tenant, &running.id).is_err());
    assert_eq!(runtime.store().get(&tenant, &queued.id).unwrap().attempt, 0);
    drop(runtime);
    assert!(lomcp_workspace::Workspace::open(&config.workspace.root).is_ok());
}
