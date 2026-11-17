#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, TenantId, Workspace};
use rusqlite::Connection;
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}
struct Fixture {
    _temp: tempfile::TempDir,
    workspace: Arc<Workspace>,
    clock: Arc<TestClock>,
    store: JobStore,
    lease: Lease,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace =
            Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("work")).unwrap());
        let clock = Arc::new(TestClock(AtomicI64::new(1_728_000_000_000)));
        let store = JobStore::open(
            workspace.clone(),
            StorePolicy {
                result_ttl_ms: 10,
                dedupe_ttl_ms: 10,
                audit_ttl_ms: 100,
                ..Default::default()
            },
            clock.clone(),
        )
        .unwrap();
        store
            .enqueue(Submission {
                tenant: tenant(),
                operation: Operation::Fill,
                input_digest: Digest::of(b"template"),
                engine_revision: Digest::of(b"engine"),
                context: CanonicalJson::parse("{}").unwrap(),
                body: CanonicalJson::parse("{}").unwrap(),
                idempotency_key: None,
                reserve_bytes: 100,
                timeout_ms: 300000,
            })
            .unwrap();
        let lease = store.claim().unwrap().unwrap();
        Self {
            _temp: temp,
            workspace,
            clock,
            store,
            lease,
        }
    }
    fn db(&self) -> Connection {
        Connection::open(self.workspace.database_path()).unwrap()
    }
    fn reserve(
        &self,
        batch: u32,
        attempt: u32,
        policy: PrivateAuditPolicy,
    ) -> Result<SuggestionReservation, Error> {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schema":"suggestion-audit-prompt/v1","request_digest":request().as_str(),
            "prompt_version":"1.0.0","prompt_sha256":Digest::of(b"asset").as_str(),
            "system":"rules","user":"private canary","response_schema":{},"limits":{}
        }))
        .unwrap();
        self.store.reserve_audited_suggestion_call(
            &self.lease,
            Default::default(),
            SuggestionCallRequest {
                execution_digest: Digest::of(b"execution"),
                request_digest: request(),
                batch,
                attempt,
                reserved_tokens: 100,
            },
            policy,
            PrivateAuditPrompt::from_semantic_json(&bytes).unwrap(),
        )
    }
    fn sent(&self) -> SentSuggestionCall {
        self.store
            .mark_suggestion_sent(self.reserve(0, 1, Default::default()).unwrap())
            .unwrap()
    }
    fn settle(&self, call: &SentSuggestionCall) {
        self.store
            .settle_suggestion_call(
                call,
                SuggestionUsage {
                    input_tokens: 60,
                    output_tokens: 10,
                },
            )
            .unwrap();
    }
    fn audit(&self, call: &SentSuggestionCall) -> Result<PrivateSuggestionAudit, Error> {
        self.store
            .private_suggestion_audit(&tenant(), self.lease.id(), call.id())
    }
    fn charge(&self) -> u64 {
        self.store
            .suggestion_budget(&tenant(), self.lease.id())
            .unwrap()
            .job_charged_tokens
    }
}
fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn request() -> Digest {
    Digest::of(b"request")
}
fn scalar(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}
fn meta() -> PrivateReceiptMetadata {
    PrivateReceiptMetadata {
        source: AuditReceiptSource::HttpJson,
        status: Some(200),
        body_state: AuditBodyState::Complete,
        missing_reason: None,
        outcome: AuditOutcome::Success,
    }
}
fn receipt() -> PrivateAuditReceipt {
    PrivateAuditReceipt::new(
        request(),
        meta(),
        Some(b" {\"owned\": \"private canary\"}\n"),
        Some(b"{\"tag\":\"private canary\"}"),
    )
    .unwrap()
}
fn eval() -> PrivateAuditEvaluation {
    PrivateAuditEvaluation::from_json(
        b"{\"values\":{\"tag\":\"private canary\"},\"eligible\":false}",
    )
    .unwrap()
}

#[test]
fn fees_precede_exact_immutable_private_receipt_and_atomic_space_conversion() {
    let f = Fixture::new();
    let call = f.sent();
    let receipt = receipt();
    let eval = eval();
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &receipt, Some(&eval)),
        Err(Error::SuggestionConflict)
    ));
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_blob_checks"),
        0
    );
    let before = scalar(
        &f.db(),
        "SELECT stored_bytes+reserved_bytes FROM llm_private_blobs",
    );
    f.settle(&call);
    f.store
        .persist_private_suggestion_receipt(&call, &receipt, Some(&eval))
        .unwrap();
    let audit = f.audit(&call).unwrap();
    assert_eq!(audit.receipt.raw_for_audit(), receipt.raw_for_audit());
    assert_eq!(
        audit.receipt.decoded_for_audit(),
        receipt.decoded_for_audit()
    );
    assert_eq!(audit.receipt.metadata(), meta());
    assert_eq!(
        audit.evaluation.unwrap().json_for_audit(),
        eval.json_for_audit()
    );
    assert_eq!(
        scalar(&f.db(), "SELECT reserved_bytes FROM llm_private_blobs"),
        0
    );
    assert_eq!(
        scalar(&f.db(), "SELECT stored_bytes FROM llm_private_blobs"),
        4096 + audit.prompt.bytes_for_audit().len() as i64
            + receipt.raw_for_audit().unwrap().len() as i64
            + receipt.decoded_for_audit().unwrap().len() as i64
    );
    assert_eq!(
        scalar(
            &f.db(),
            "SELECT stored_bytes-length(evaluation_body) FROM llm_private_refs"
        ),
        4096
    );
    let after = scalar(
        &f.db(),
        "SELECT (SELECT stored_bytes FROM llm_private_blobs)+(SELECT stored_bytes FROM llm_private_refs)",
    );
    assert!(after < before);
    assert_eq!(f.charge(), 70);
    assert_eq!(
        scalar(
            &f.db(),
            "SELECT COUNT(*) FROM audit WHERE event LIKE 'llm_%' AND payload IS NOT NULL"
        ),
        0
    );
    assert!(matches!(
        f.store.private_suggestion_audit(
            &TenantId::parse("other").unwrap(),
            f.lease.id(),
            call.id()
        ),
        Err(Error::NotFound)
    ));
}

#[test]
fn write_failure_keeps_fees_and_entire_reservation_then_same_receipt_retries_without_rebilling() {
    let f = Fixture::new();
    let call = f.sent();
    f.settle(&call);
    let receipt = receipt();
    let evaluated = eval();
    let db = f.db();
    db.execute_batch("CREATE TRIGGER fail_private_ref BEFORE INSERT ON llm_private_refs BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &receipt, Some(&evaluated)),
        Err(Error::Database(_))
    ));
    assert_eq!(f.charge(), 70);
    assert_eq!(
        scalar(&db, "SELECT COUNT(*) FROM llm_private_blob_checks"),
        0
    );
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM llm_private_refs"), 0);
    assert_eq!(
        scalar(&db, "SELECT reserved_bytes FROM llm_private_blobs"),
        PRIVATE_OUTPUT_RESERVATION as i64
    );
    assert!(matches!(f.audit(&call), Err(Error::SuggestionPending)));
    db.execute_batch("DROP TRIGGER fail_private_ref").unwrap();
    f.store
        .persist_private_suggestion_receipt(&call, &receipt, Some(&evaluated))
        .unwrap();
    f.clock.0.fetch_add(1, Ordering::SeqCst);
    f.store
        .persist_private_suggestion_receipt(&call, &receipt, Some(&evaluated))
        .unwrap();
    let changed =
        PrivateAuditEvaluation::from_json(b"{\"values\":{\"tag\":\"different\"}}").unwrap();
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &receipt, Some(&changed)),
        Err(Error::SuggestionConflict)
    ));
    let changed = PrivateAuditReceipt::new(
        request(),
        meta(),
        Some(b"{\"different\":true}"),
        receipt.decoded_for_audit(),
    )
    .unwrap();
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &changed, Some(&evaluated)),
        Err(Error::SuggestionConflict)
    ));
    assert_eq!(
        scalar(&db, "SELECT COUNT(*) FROM llm_private_blob_checks"),
        1
    );
    assert_eq!(f.charge(), 70);
}

#[test]
fn private_reads_reject_tampered_body_metadata_checksum_evaluation_and_accounting() {
    for sql in [
        "UPDATE llm_private_blobs SET response_body=zeroblob(length(response_body))",
        "UPDATE llm_private_blobs SET decoded_body=zeroblob(length(decoded_body))",
        "UPDATE llm_private_blobs SET outcome='refusal'",
        "UPDATE llm_private_blobs SET updated_at=updated_at+1",
        "UPDATE llm_private_blob_checks SET payload_digest='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'",
        "UPDATE llm_private_blob_checks SET recorded_at=recorded_at+1",
        "DELETE FROM llm_private_blob_checks",
        "UPDATE llm_private_blobs SET stored_bytes=0",
        "UPDATE llm_private_refs SET stored_bytes=0",
        "UPDATE llm_private_refs SET evaluation_body=zeroblob(length(evaluation_body))",
    ] {
        let f = Fixture::new();
        let call = f.sent();
        f.settle(&call);
        f.store
            .persist_private_suggestion_receipt(&call, &receipt(), Some(&eval()))
            .unwrap();
        f.db().execute_batch(sql).unwrap();
        assert!(
            matches!(f.audit(&call), Err(Error::Corrupt)),
            "mutation must fail closed"
        );
        assert_eq!(f.charge(), 70);
    }
}

#[test]
fn row_slots_are_reserved_before_sending_and_wrong_stored_bytes_cannot_authorize_send() {
    let f = Fixture::new();
    assert!(matches!(
        f.reserve(
            0,
            1,
            PrivateAuditPolicy {
                global_rows: 3,
                tenant_rows: 3,
                ..Default::default()
            }
        ),
        Err(Error::Capacity)
    ));
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls"), 0);
    let call = f
        .reserve(
            0,
            1,
            PrivateAuditPolicy {
                global_rows: 4,
                tenant_rows: 4,
                ..Default::default()
            },
        )
        .unwrap();
    f.db()
        .execute_batch("UPDATE llm_private_blobs SET stored_bytes=0")
        .unwrap();
    assert!(matches!(
        f.store.mark_suggestion_sent(call),
        Err(Error::Corrupt)
    ));
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls WHERE state='sent'"),
        0
    );
}

#[test]
fn unknown_prefix_and_late_cancelled_receipt_preserve_cost_without_reviving_job() {
    let f = Fixture::new();
    let call = f.sent();
    f.store.cancel(&tenant(), f.lease.id()).unwrap();
    let receipt = PrivateAuditReceipt::new(
        request(),
        PrivateReceiptMetadata {
            body_state: AuditBodyState::Incomplete,
            outcome: AuditOutcome::Transport,
            ..meta()
        },
        Some(b"{\"partial\":"),
        None,
    )
    .unwrap();
    f.store
        .persist_private_suggestion_receipt(&call, &receipt, None)
        .unwrap();
    assert_eq!(f.charge(), 100);
    assert!(f.audit(&call).unwrap().evaluation.is_none());
    f.settle(&call);
    assert_eq!(f.charge(), 70);
    f.store
        .persist_private_suggestion_receipt(&call, &receipt, None)
        .unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM jobs WHERE state='cancelled'"),
        1
    );
    f.clock.0.fetch_add(101, Ordering::SeqCst);
    f.store.cleanup().unwrap();
    assert!(f.audit(&call).is_ok());
    f.clock.0.fetch_add(90 * 86_400_000, Ordering::SeqCst);
    assert!(matches!(f.audit(&call), Err(Error::NotFound)));
    f.store.cleanup().unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_blob_checks"),
        0
    );
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_blobs"), 0);
}

#[test]
fn success_needs_known_usage_and_complete_evaluation_and_request_binding() {
    let f = Fixture::new();
    let call = f.sent();
    f.store
        .mark_suggestion_unknown(&call, SuggestionUnknownReason::Protocol)
        .unwrap();
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &receipt(), Some(&eval())),
        Err(Error::SuggestionConflict)
    ));
    f.settle(&call);
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &receipt(), None),
        Err(Error::SuggestionConflict)
    ));
    let wrong =
        PrivateAuditReceipt::new(Digest::of(b"other"), meta(), Some(b"{}"), Some(b"{}")).unwrap();
    assert!(matches!(
        f.store
            .persist_private_suggestion_receipt(&call, &wrong, Some(&eval())),
        Err(Error::SuggestionConflict)
    ));
    assert_eq!(f.charge(), 70);
}

#[test]
fn failed_retry_keeps_its_receipt_after_later_attempt_owns_batch_evaluation() {
    let f = Fixture::new();
    let first = f.sent();
    f.settle(&first);
    let failure = PrivateAuditReceipt::new(
        request(),
        PrivateReceiptMetadata {
            outcome: AuditOutcome::Protocol,
            ..meta()
        },
        Some(b"{\"invalid\":true}"),
        None,
    )
    .unwrap();
    f.store
        .persist_private_suggestion_receipt(&first, &failure, None)
        .unwrap();
    let second = f
        .store
        .mark_suggestion_sent(f.reserve(0, 2, Default::default()).unwrap())
        .unwrap();
    f.settle(&second);
    f.store
        .persist_private_suggestion_receipt(&second, &receipt(), Some(&eval()))
        .unwrap();
    assert!(f.audit(&first).unwrap().evaluation.is_none());
    assert!(f.audit(&second).unwrap().evaluation.is_some());
    f.store
        .persist_private_suggestion_receipt(&first, &failure, None)
        .unwrap();
    assert_eq!(f.charge(), 140);
}

#[test]
fn error_bodies_invalid_metadata_and_all_payload_overflows_are_refused_before_copy() {
    for body in [
        br#"{"error":{"message":"credential echo"}}"#.as_slice(),
        br#"{"type":"error","error":null}"#,
        br#"{"error":{},"error":null}"#,
    ] {
        assert!(PrivateAuditReceipt::new(request(), meta(), Some(body), Some(b"{}")).is_err());
    }
    assert!(
        PrivateAuditReceipt::new(
            request(),
            PrivateReceiptMetadata {
                status: Some(401),
                ..meta()
            },
            Some(b"{}"),
            Some(b"{}")
        )
        .is_err()
    );
    assert!(
        PrivateAuditReceipt::new(
            request(),
            meta(),
            Some(&vec![b'x'; PRIVATE_RECEIPT_LIMIT + 1]),
            Some(b"{}")
        )
        .is_err()
    );
    assert!(
        PrivateAuditReceipt::new(
            request(),
            meta(),
            Some(b"{}"),
            Some(&vec![b'x'; PRIVATE_DECODED_LIMIT + 1])
        )
        .is_err()
    );
    assert!(PrivateAuditEvaluation::from_json(&vec![b'x'; PRIVATE_EVALUATION_LIMIT + 1]).is_err());
    assert!(PrivateAuditEvaluation::from_json(b"[]").is_err());
    let near_limit = format!(
        "{{\"data\":\"{}\"}}",
        "x".repeat(PRIVATE_EVALUATION_LIMIT - 20)
    );
    assert!(PrivateAuditEvaluation::from_json(near_limit.as_bytes()).is_err());
    assert!(
        PrivateAuditReceipt::new(request(), meta(), Some(br#"{"error":null}"#), Some(b"{}"))
            .is_ok()
    );
}

#[test]
fn escaped_error_envelopes_cannot_bypass_body_policy() {
    for raw in [
        br#"{"\u0065rror":{"message":"credential echo"}}"#.as_slice(),
        br#"{"type":"\u0065rror"}"#,
    ] {
        assert!(PrivateAuditReceipt::new(request(), meta(), Some(raw), Some(b"{}")).is_err());
    }
}

#[test]
fn valid_evaluation_envelope_cannot_be_swapped_between_calls() {
    let f = Fixture::new();
    let first = f.sent();
    f.settle(&first);
    f.store
        .persist_private_suggestion_receipt(&first, &receipt(), Some(&eval()))
        .unwrap();
    let second = f
        .store
        .mark_suggestion_sent(f.reserve(1, 1, Default::default()).unwrap())
        .unwrap();
    f.settle(&second);
    f.store
        .persist_private_suggestion_receipt(&second, &receipt(), Some(&eval()))
        .unwrap();
    let body: Vec<u8> = f
        .db()
        .query_row(
            "SELECT evaluation_body FROM llm_private_refs WHERE batch=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    f.db()
        .execute(
            "UPDATE llm_private_refs SET evaluation_body=?1 WHERE batch=1",
            [body],
        )
        .unwrap();
    assert!(f.audit(&first).is_ok());
    assert!(matches!(f.audit(&second), Err(Error::Corrupt)));
}

#[test]
fn late_successful_receipt_is_retained_without_reinstating_cancelled_job() {
    let f = Fixture::new();
    let call = f.sent();
    f.store.cancel(&tenant(), f.lease.id()).unwrap();
    f.settle(&call);
    f.store
        .persist_private_suggestion_receipt(&call, &receipt(), Some(&eval()))
        .unwrap();
    assert!(f.audit(&call).unwrap().evaluation.is_some());
    assert_eq!(f.charge(), 70);
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM jobs WHERE state='cancelled'"),
        1
    );
    assert!(matches!(
        f.store
            .succeed(&f.lease, &CanonicalJson::parse("{}").unwrap(), None),
        Err(Error::StaleLease)
    ));
}
