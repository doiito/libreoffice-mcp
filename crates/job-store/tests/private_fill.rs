#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
use rusqlite::Connection;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

const MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    workspace: Arc<Workspace>,
    store: JobStore,
    input: Digest,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace =
            Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("work")).unwrap());
        let input = workspace
            .tenant(&tenant())
            .unwrap()
            .put_cas(b"immutable template", 1024)
            .unwrap();
        let store = JobStore::open(
            workspace.clone(),
            StorePolicy {
                lease_ms: 10_000,
                ..Default::default()
            },
            Arc::new(TestClock(AtomicI64::new(1_728_000_000_000))),
        )
        .unwrap();
        store
            .register_template(
                &tenant(),
                &InboxName::parse("immutable.docx").unwrap(),
                &input,
                1024,
            )
            .unwrap();
        Self {
            _temp: temp,
            workspace,
            store,
            input,
        }
    }

    fn submission(&self, key: Option<&str>) -> Submission {
        Submission {
            tenant: tenant(),
            operation: Operation::Fill,
            input_digest: self.input.clone(),
            engine_revision: Digest::of(b"engine"),
            context: CanonicalJson::parse("{\"schema\":\"native/v2\"}").unwrap(),
            body: CanonicalJson::parse("{\"values\":{}}").unwrap(),
            idempotency_key: key.map(str::to_owned),
            reserve_bytes: 1024,
            timeout_ms: 300_000,
        }
    }

    fn preview(&self, automatic: bool) -> JobId {
        self.preview_with_sticky_budget(automatic, false)
    }

    fn preview_with_sticky_budget(&self, automatic: bool, sticky: bool) -> JobId {
        let enqueued = self.store.enqueue(self.submission(None)).unwrap();
        let lease = self.store.claim().unwrap().unwrap();
        assert_eq!(lease.id(), &enqueued.id);
        let request = Digest::of(b"request");
        let prompt = serde_json::to_vec(&json!({
            "schema":"suggestion-audit-prompt/v1",
            "request_digest":request.as_str(),
            "prompt_version":"prompt-1",
            "prompt_sha256":Digest::of(b"prompt asset").as_str(),
            "system":"rules",
            "user":"private values",
            "response_schema":{},
            "limits":{}
        }))
        .unwrap();
        let call = self
            .store
            .reserve_audited_suggestion_call(
                &lease,
                Default::default(),
                SuggestionCallRequest {
                    execution_digest: Digest::of(b"execution"),
                    request_digest: request.clone(),
                    batch: 0,
                    attempt: 1,
                    reserved_tokens: 100,
                },
                Default::default(),
                PrivateAuditPrompt::from_semantic_json(&prompt).unwrap(),
            )
            .unwrap();
        let sent = self.store.mark_suggestion_sent(call).unwrap();
        self.store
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
            Some(br#"{"response":"private"}"#),
            Some(br#"{"values":{"customer":"Model value"}}"#),
        )
        .unwrap();
        let evaluation = PrivateAuditEvaluation::from_json(
            &serde_json::to_vec(&json!({
                "schema":"suggestion-policy-evaluation/v1",
                "policy_revision":"policy-1",
                "policy_sha256":policy_digest().as_str(),
                "component_sha256":component_digest().as_str(),
                "suggestions":[{
                    "tag":"customer",
                    "value":"Model value",
                    "evidence":"source",
                    "grade":"explicit",
                    "high_risk":false,
                    "confirmation_required":!automatic,
                    "automatic_eligible":automatic,
                    "reason":"policy"
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        self.store
            .persist_private_suggestion_receipt(&sent, &receipt, Some(&evaluation))
            .unwrap();
        if sticky {
            self.store.require_suggestion_preview(&lease).unwrap();
        }
        self.store
            .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None)
            .unwrap();
        enqueued.id
    }

    fn authorize(
        &self,
        preview: JobId,
        mode: SuggestionFillMode,
        value: &str,
        key: &str,
    ) -> Result<Enqueued, Error> {
        self.store.enqueue_suggested_fill(
            self.submission(Some(key)),
            NativeAdmission {
                source: InputRef::Cas(self.input.clone()),
                target: None,
            },
            SuggestionFillRequest::new(
                preview,
                mode,
                SuggestionPolicyIdentity::new("policy-1", policy_digest(), component_digest())
                    .unwrap(),
                vec![SuggestionFillDecision::new("customer", value).unwrap()],
            )
            .unwrap(),
            Default::default(),
        )
    }

    fn db(&self) -> Connection {
        Connection::open(self.workspace.database_path()).unwrap()
    }
}

#[test]
fn sticky_preview_budget_blocks_automatic_but_not_explicit_confirmation() {
    let f = Fixture::new();
    let preview = f.preview_with_sticky_budget(true, true);
    assert!(matches!(
        f.authorize(
            preview.clone(),
            SuggestionFillMode::Automatic,
            "Model value",
            "sticky-auto"
        ),
        Err(Error::SuggestionBudget)
    ));
    f.authorize(
        preview,
        SuggestionFillMode::Confirmed,
        "Model value",
        "sticky-confirmed",
    )
    .unwrap();
}

#[test]
fn tampered_private_decision_envelope_fails_closed_after_claim() {
    let f = Fixture::new();
    let preview = f.preview(true);
    let job = f
        .authorize(
            preview,
            SuggestionFillMode::Automatic,
            "Model value",
            "tamper",
        )
        .unwrap();
    let lease = f.store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &job.id);
    f.db()
        .execute(
            "UPDATE llm_private_fill_authorizations SET decision_body=zeroblob(length(decision_body)) WHERE job_id=?1",
            [job.id.as_str()],
        )
        .unwrap();
    assert!(matches!(
        f.store.private_fill_authorization(&lease),
        Err(Error::Corrupt)
    ));
    assert!(matches!(
        f.store
            .succeed_native(&lease, &CanonicalJson::parse("{}").unwrap(), None, MIME),
        Err(Error::SuggestionConflict)
    ));
}

fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn policy_digest() -> Digest {
    Digest::of(b"policy")
}
fn component_digest() -> Digest {
    Digest::of(b"component")
}

fn report(input: &Digest, provenance: &str, value: &str) -> serde_json::Value {
    json!({
        "template_sha256":input.as_str(),
        "prompt_version":null,
        "job_id":null,
        "filled":[{
            "tag":"customer",
            "provenance":provenance,
            "value_sha256":Digest::of(value.as_bytes()).as_str()
        }]
    })
}

#[test]
fn exact_automatic_candidate_becomes_llm_and_consumes_with_publication() {
    let f = Fixture::new();
    let preview = f.preview(true);
    let job = f
        .authorize(
            preview.clone(),
            SuggestionFillMode::Automatic,
            "Model value",
            "fill-auto",
        )
        .unwrap();
    let reused = f
        .authorize(
            preview,
            SuggestionFillMode::Automatic,
            "Model value",
            "fill-auto",
        )
        .unwrap();
    assert!(reused.reused && reused.id == job.id);
    let lease = f.store.claim().unwrap().unwrap();
    let authorization = f.store.private_fill_authorization(&lease).unwrap().unwrap();
    assert_eq!(
        authorization.llm_values_json(),
        r#"{"customer":"Model value"}"#
    );
    assert!(matches!(
        f.store
            .succeed_native(&lease, &CanonicalJson::parse("{}").unwrap(), None, MIME),
        Err(Error::SuggestionConflict)
    ));
    let mut fill_report = report(&f.input, "llm", "Model value");
    let proof = authorization
        .validate_and_stamp_report(&mut fill_report)
        .unwrap();
    assert_eq!(fill_report["prompt_version"], "prompt-1");
    assert_eq!(fill_report["job_id"], lease.id().as_str());
    let files = f.workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(b"new output", 1024).unwrap();
    f.store.prepare_publication(&lease, &plan).unwrap();
    let artifact = files.publish_planned(&plan, b"new output", 1024).unwrap();
    f.store
        .succeed_native_authorized(
            &lease,
            &CanonicalJson::parse(&json!({"report":fill_report}).to_string()).unwrap(),
            &artifact,
            MIME,
            &proof,
        )
        .unwrap();
    let state: String = f
        .db()
        .query_row(
            "SELECT state FROM llm_private_fill_authorizations WHERE job_id=?1",
            [job.id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "consumed");
}

#[test]
fn automatic_modification_is_rejected_but_confirmed_modification_is_user() {
    let f = Fixture::new();
    let automatic = f.preview(true);
    assert!(matches!(
        f.authorize(
            automatic,
            SuggestionFillMode::Automatic,
            "Human edit",
            "bad-auto"
        ),
        Err(Error::SuggestionConflict)
    ));
    let confirmed = f.preview(false);
    f.authorize(
        confirmed,
        SuggestionFillMode::Confirmed,
        "Human edit",
        "confirmed",
    )
    .unwrap();
    let lease = f.store.claim().unwrap().unwrap();
    let authorization = f.store.private_fill_authorization(&lease).unwrap().unwrap();
    assert_eq!(authorization.llm_values_json(), "{}");
    let mut wrong = report(&f.input, "llm", "Human edit");
    assert!(matches!(
        authorization.validate_and_stamp_report(&mut wrong),
        Err(Error::SuggestionConflict)
    ));
    let mut correct = report(&f.input, "user", "Human edit");
    authorization
        .validate_and_stamp_report(&mut correct)
        .unwrap();
}

#[test]
fn current_policy_and_immutable_input_are_revalidated() {
    let f = Fixture::new();
    let preview = f.preview(true);
    let wrong_policy = SuggestionFillRequest::new(
        preview.clone(),
        SuggestionFillMode::Automatic,
        SuggestionPolicyIdentity::new("policy-2", policy_digest(), component_digest()).unwrap(),
        vec![SuggestionFillDecision::new("customer", "Model value").unwrap()],
    )
    .unwrap();
    assert!(matches!(
        f.store.enqueue_suggested_fill(
            f.submission(Some("wrong-policy")),
            NativeAdmission {
                source: InputRef::Cas(f.input.clone()),
                target: None,
            },
            wrong_policy,
            Default::default(),
        ),
        Err(Error::SuggestionConflict)
    ));
    assert!(matches!(
        f.store.enqueue_suggested_fill(
            f.submission(Some("save-target")),
            NativeAdmission {
                source: InputRef::Cas(f.input.clone()),
                target: Some(WriteTarget::New(
                    lomcp_workspace::DocumentName::parse("must-not-save.docx").unwrap()
                )),
            },
            SuggestionFillRequest::new(
                preview,
                SuggestionFillMode::Automatic,
                SuggestionPolicyIdentity::new("policy-1", policy_digest(), component_digest(),)
                    .unwrap(),
                vec![SuggestionFillDecision::new("customer", "Model value").unwrap()],
            )
            .unwrap(),
            Default::default(),
        ),
        Err(Error::Invalid("suggestion fill admission"))
    ));
}
