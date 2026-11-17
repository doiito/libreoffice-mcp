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
                lease_ms: 1_000,
                ..Default::default()
            },
            clock.clone(),
        )
        .unwrap();
        Self {
            _temp: temp,
            workspace,
            clock,
            store,
        }
    }
    fn job(&self, name: &str) -> Lease {
        self.store
            .enqueue(Submission {
                tenant: TenantId::parse(name).unwrap(),
                operation: Operation::Fill,
                input_digest: Digest::of(b"template"),
                engine_revision: Digest::of(b"engine"),
                context: CanonicalJson::parse("{}").unwrap(),
                body: CanonicalJson::parse("{}").unwrap(),
                idempotency_key: None,
                reserve_bytes: 100,
                timeout_ms: 300_000,
            })
            .unwrap();
        self.store.claim().unwrap().unwrap()
    }
    fn db(&self) -> Connection {
        Connection::open(self.workspace.database_path()).unwrap()
    }
    fn probe(&self, lease: &Lease) -> PrivateSuggestionCacheProbe {
        self.store
            .probe_private_suggestion_cache(lease, &binding(), Default::default())
            .unwrap()
    }
    fn publish(&self, lease: &Lease, claim: &PrivateSuggestionCacheClaim) -> SentSuggestionCall {
        let prompt = serde_json::to_vec(&serde_json::json!({
            "schema":"suggestion-audit-prompt/v1",
            "request_digest":request().as_str(),
            "prompt_version":"1.0.0",
            "prompt_sha256":Digest::of(b"asset").as_str(),
            "system":"rules",
            "user":"private cache canary",
            "response_schema":{},
            "limits":{}
        }))
        .unwrap();
        let reservation = self
            .store
            .reserve_audited_suggestion_call(
                lease,
                Default::default(),
                SuggestionCallRequest {
                    execution_digest: execution(),
                    request_digest: request(),
                    batch: 0,
                    attempt: 1,
                    reserved_tokens: 100,
                },
                Default::default(),
                PrivateAuditPrompt::from_semantic_json(&prompt).unwrap(),
            )
            .unwrap();
        let sent = self.store.mark_suggestion_sent(reservation).unwrap();
        self.store
            .settle_suggestion_call(
                &sent,
                SuggestionUsage {
                    input_tokens: 60,
                    output_tokens: 10,
                },
            )
            .unwrap();
        self.store
            .persist_private_suggestion_receipt_cached(&sent, &receipt(), &evaluation(), claim)
            .unwrap();
        sent
    }
}
fn execution() -> Digest {
    Digest::of(b"execution")
}
fn request() -> Digest {
    Digest::of(b"request")
}
fn binding() -> PrivateSuggestionCacheBinding {
    PrivateSuggestionCacheBinding::new(execution(), 0, request()).unwrap()
}
fn receipt() -> PrivateAuditReceipt {
    PrivateAuditReceipt::new(
        request(),
        PrivateReceiptMetadata {
            source: AuditReceiptSource::HttpJson,
            status: Some(200),
            body_state: AuditBodyState::Complete,
            missing_reason: None,
            outcome: AuditOutcome::Success,
        },
        Some(br#"{"response":"private cache canary"}"#),
        Some(br#"{"values":{"tag":"private cache canary"}}"#),
    )
    .unwrap()
}
fn evaluation() -> PrivateAuditEvaluation {
    PrivateAuditEvaluation::from_json(br#"{"eligible":false,"revision":"current"}"#).unwrap()
}
fn scalar(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn exclusive_claim_waits_then_cancel_atomically_transfers_without_a_call() {
    let f = Fixture::new();
    let first = f.job("tenant-a");
    let first_claim = match f.probe(&first) {
        PrivateSuggestionCacheProbe::Claimed(claim) => claim,
        _ => panic!("first job did not acquire claim"),
    };
    let second = f.job("tenant-a");
    assert!(matches!(
        f.probe(&second),
        PrivateSuggestionCacheProbe::Pending { .. }
    ));
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls"), 0);
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_claims"),
        1
    );
    f.store
        .cancel(first.tenant(), first.id())
        .expect("cancel removes the exact claim");
    assert!(matches!(
        f.probe(&second),
        PrivateSuggestionCacheProbe::Claimed(_)
    ));
    // The old process-local handle must not remove the new owner's row.
    f.store
        .release_private_suggestion_cache_claim(&first_claim)
        .unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_claims"),
        1
    );
}

#[test]
fn heartbeat_renews_claim_with_the_job_lease_and_release_is_exact() {
    let f = Fixture::new();
    let lease = f.job("tenant-a");
    let claim = match f.probe(&lease) {
        PrivateSuggestionCacheProbe::Claimed(claim) => claim,
        _ => panic!("claim expected"),
    };
    let before = scalar(&f.db(), "SELECT expires_at FROM llm_private_claims");
    f.clock.0.fetch_add(500, Ordering::SeqCst);
    f.store.heartbeat(&lease, Stage::Computing).unwrap();
    let after = scalar(&f.db(), "SELECT expires_at FROM llm_private_claims");
    let job = scalar(&f.db(), "SELECT lease_until FROM jobs");
    assert!(after > before);
    assert_eq!(after, job);
    f.store
        .release_private_suggestion_cache_claim(&claim)
        .unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_claims"),
        0
    );
}

#[test]
fn paid_receipt_publishes_cache_atomically_and_hit_creates_current_ref_without_fee() {
    let f = Fixture::new();
    let first = f.job("tenant-a");
    let claim = match f.probe(&first) {
        PrivateSuggestionCacheProbe::Claimed(claim) => claim,
        _ => panic!("claim expected"),
    };
    let call = f.publish(&first, &claim);
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_cache"), 1);
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_claims"),
        0
    );
    assert!(
        f.store
            .private_suggestion_audit(first.tenant(), first.id(), call.id())
            .is_ok()
    );

    let second = f.job("tenant-a");
    let hit = match f.probe(&second) {
        PrivateSuggestionCacheProbe::Hit(hit) => hit,
        _ => panic!("verified cache hit expected"),
    };
    assert!(hit.decoded_response().contains("private cache canary"));
    f.store
        .persist_private_suggestion_cache_hit(
            &second,
            &binding(),
            Default::default(),
            &hit,
            &PrivateAuditEvaluation::from_json(
                br#"{"eligible":true,"revision":"recomputed-current"}"#,
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        scalar(
            &f.db(),
            "SELECT COUNT(*) FROM llm_private_refs WHERE ref_source='cache'"
        ),
        1
    );
    assert!(matches!(
        f.store.suggestion_budget(second.tenant(), second.id()),
        Err(Error::NotFound)
    ));

    let other = f.job("tenant-b");
    assert!(matches!(
        f.probe(&other),
        PrivateSuggestionCacheProbe::Claimed(_)
    ));
}

#[test]
fn tampered_cached_payload_fails_closed_without_new_claim_or_fee() {
    let f = Fixture::new();
    let first = f.job("tenant-a");
    let claim = match f.probe(&first) {
        PrivateSuggestionCacheProbe::Claimed(claim) => claim,
        _ => panic!("claim expected"),
    };
    f.publish(&first, &claim);
    f.db()
        .execute(
            "UPDATE llm_private_blobs SET decoded_body=zeroblob(length(decoded_body))",
            [],
        )
        .unwrap();
    let next = f.job("tenant-a");
    assert!(matches!(
        f.store
            .probe_private_suggestion_cache(&next, &binding(), Default::default()),
        Err(Error::Corrupt)
    ));
    assert_eq!(
        scalar(&f.db(), "SELECT COUNT(*) FROM llm_private_claims"),
        0
    );
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls"), 1);
}

#[test]
fn cache_insert_failure_rolls_back_receipt_ref_and_claim_but_never_the_fee() {
    let f = Fixture::new();
    let lease = f.job("tenant-a");
    let claim = match f.probe(&lease) {
        PrivateSuggestionCacheProbe::Claimed(claim) => claim,
        _ => panic!("claim expected"),
    };
    f.db()
        .execute_batch(
            "CREATE TRIGGER fail_cache BEFORE INSERT ON llm_private_cache BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
    let prompt = serde_json::to_vec(&serde_json::json!({
        "schema":"suggestion-audit-prompt/v1","request_digest":request().as_str(),
        "prompt_version":"1.0.0","prompt_sha256":Digest::of(b"asset").as_str(),
        "system":"rules","user":"private","response_schema":{},"limits":{}
    }))
    .unwrap();
    let sent = f
        .store
        .mark_suggestion_sent(
            f.store
                .reserve_audited_suggestion_call(
                    &lease,
                    Default::default(),
                    SuggestionCallRequest {
                        execution_digest: execution(),
                        request_digest: request(),
                        batch: 0,
                        attempt: 1,
                        reserved_tokens: 100,
                    },
                    Default::default(),
                    PrivateAuditPrompt::from_semantic_json(&prompt).unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
    f.store
        .settle_suggestion_call(
            &sent,
            SuggestionUsage {
                input_tokens: 60,
                output_tokens: 10,
            },
        )
        .unwrap();
    assert!(
        f.store
            .persist_private_suggestion_receipt_cached(&sent, &receipt(), &evaluation(), &claim)
            .is_err()
    );
    let db = f.db();
    assert_eq!(scalar(&db, "SELECT charged FROM llm_calls"), 70);
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM llm_private_cache"), 0);
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM llm_private_refs"), 0);
    assert_eq!(
        scalar(&db, "SELECT COUNT(*) FROM llm_private_blob_checks"),
        0
    );
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM llm_private_claims"), 1);
}
