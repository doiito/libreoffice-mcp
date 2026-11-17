#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, TenantId, Workspace};
use rusqlite::Connection;
use std::sync::{
    Arc, Barrier,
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
    policy: StorePolicy,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace =
            Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("work")).unwrap());
        Self {
            _temp: temp,
            workspace,
            clock: Arc::new(TestClock(AtomicI64::new(1_728_000_000_000))),
            policy: StorePolicy {
                result_ttl_ms: 10,
                dedupe_ttl_ms: 10,
                audit_ttl_ms: 100,
                ..Default::default()
            },
        }
    }
    fn open(&self) -> JobStore {
        JobStore::open(
            self.workspace.clone(),
            self.policy.clone(),
            self.clock.clone(),
        )
        .unwrap()
    }
    fn db(&self) -> Connection {
        Connection::open(self.workspace.database_path()).unwrap()
    }
    fn lease(&self, store: &JobStore) -> Lease {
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
        store.claim().unwrap().unwrap()
    }
}
fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn request(batch: u32) -> SuggestionCallRequest {
    SuggestionCallRequest {
        execution_digest: Digest::of(b"exec"),
        request_digest: Digest::of(b"request"),
        batch,
        attempt: 1,
        reserved_tokens: 100,
    }
}
fn bytes(user: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"schema":"suggestion-audit-prompt/v1",
    "request_digest":Digest::of(b"request").as_str(),"prompt_version":"1.0.0","prompt_sha256":Digest::of(b"asset").as_str(),
    "system":"fixed rules","user":user,"response_schema":{},"limits":{}})).unwrap()
}
fn prompt() -> PrivateAuditPrompt {
    PrivateAuditPrompt::from_semantic_json(&bytes("private canary never in public audit")).unwrap()
}
fn reserve(
    store: &JobStore,
    lease: &Lease,
    policy: PrivateAuditPolicy,
) -> Result<SuggestionReservation, Error> {
    store.reserve_audited_suggestion_call(
        lease,
        SuggestionBudgetPolicy::default(),
        request(0),
        policy,
        prompt(),
    )
}
fn scalar(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn capacity_failure_rolls_back_tokens_session_prompt_and_normal_audit() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let db = f.db();
    let events = scalar(&db, "SELECT COUNT(*) FROM audit");
    assert!(matches!(
        reserve(
            &store,
            &lease,
            PrivateAuditPolicy {
                global_bytes: 1,
                tenant_bytes: 1,
                job_bytes: 1,
                ..Default::default()
            }
        ),
        Err(Error::Capacity)
    ));
    for table in [
        "llm_calls",
        "llm_jobs",
        "llm_days",
        "llm_private_sessions",
        "llm_private_blobs",
    ] {
        assert_eq!(scalar(&db, &format!("SELECT COUNT(*) FROM {table}")), 0);
    }
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM audit"), events);
}

#[test]
fn exact_prompt_persists_before_send_and_never_enters_public_audit() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let reservation = reserve(&store, &lease, Default::default()).unwrap();
    let expected = bytes("private canary never in public audit");
    let read = store
        .private_suggestion_prompt(&tenant(), lease.id(), reservation.id())
        .unwrap();
    assert_eq!(read.bytes_for_audit(), expected);
    assert_eq!(read.sha256(), &Digest::of(&expected));
    let events = store.audit_page(&tenant(), lease.id(), 0, 100).unwrap();
    assert!(
        events
            .iter()
            .filter(|e| e.event.starts_with("llm_"))
            .all(|e| e.payload.is_none())
    );
    assert!(events.iter().all(|e| {
        e.payload
            .as_ref()
            .is_none_or(|p| !p.as_str().contains("private canary"))
    }));
    let sent = store.mark_suggestion_sent(reservation).unwrap();
    store
        .mark_suggestion_unknown(&sent, SuggestionUnknownReason::Transport)
        .unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT reserved_bytes FROM llm_private_blobs"),
        PRIVATE_OUTPUT_RESERVATION as i64
    );
    store
        .settle_suggestion_call(
            &sent,
            SuggestionUsage {
                input_tokens: 110,
                output_tokens: 5,
            },
        )
        .unwrap();
    assert_eq!(
        store
            .suggestion_budget(&tenant(), lease.id())
            .unwrap()
            .job_charged_tokens,
        115
    );
    assert!(matches!(
        store.succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None),
        Err(Error::SuggestionPending)
    ));
}

#[test]
fn missing_corrupt_or_insufficient_private_data_never_grants_network_permission() {
    for sql in [
        "DELETE FROM llm_private_sessions",
        "UPDATE llm_private_blobs SET reserved_bytes=1",
        "UPDATE llm_private_blobs SET prompt_digest='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'",
    ] {
        let f = Fixture::new();
        let store = f.open();
        let lease = f.lease(&store);
        let reservation = reserve(&store, &lease, Default::default()).unwrap();
        f.db().execute(sql, []).unwrap();
        assert!(store.mark_suggestion_sent(reservation).is_err());
        assert_eq!(
            scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls WHERE state='sent'"),
            0
        );
    }
}

#[test]
fn private_job_cannot_downgrade_to_legacy_and_reads_are_tenant_job_bound() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let first = reserve(&store, &lease, Default::default()).unwrap();
    assert!(matches!(
        store.reserve_suggestion_call(&lease, SuggestionBudgetPolicy::default(), request(1)),
        Err(Error::SuggestionConflict)
    ));
    assert!(matches!(
        store.private_suggestion_prompt(&TenantId::parse("other").unwrap(), lease.id(), first.id()),
        Err(Error::NotFound)
    ));
    let another = f.lease(&store);
    assert!(matches!(
        store.private_suggestion_prompt(&tenant(), another.id(), first.id()),
        Err(Error::NotFound)
    ));
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls"), 1);
}

#[test]
fn legacy_reservation_cannot_send_after_auditing_is_enabled_and_ttl_is_fixed() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let legacy = store
        .reserve_suggestion_call(&lease, Default::default(), request(10))
        .unwrap();
    let first = reserve(
        &store,
        &lease,
        PrivateAuditPolicy {
            retention_days: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let expiry = scalar(&f.db(), "SELECT expires_at FROM llm_private_sessions");
    assert!(matches!(
        store.mark_suggestion_sent(legacy),
        Err(Error::SuggestionConflict)
    ));
    let second = store
        .reserve_audited_suggestion_call(
            &lease,
            Default::default(),
            request(1),
            PrivateAuditPolicy {
                retention_days: 3650,
                ..Default::default()
            },
            prompt(),
        )
        .unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT expires_at FROM llm_private_sessions"),
        expiry
    );
    store.release_suggestion_reservation(&first).unwrap();
    store.release_suggestion_reservation(&second).unwrap();
    store.cancel(&tenant(), lease.id()).unwrap();
    assert_eq!(
        store
            .suggestion_budget(&tenant(), lease.id())
            .unwrap()
            .job_charged_tokens,
        0
    );
}

#[test]
fn two_connections_cannot_overspend_the_same_audit_capacity() {
    let f = Fixture::new();
    let a = Arc::new(f.open());
    let b = Arc::new(f.open());
    let la = f.lease(&a);
    let lb = f.lease(&b);
    let size = 512 + 4096 + prompt().bytes_for_audit().len() as u64 + PRIVATE_OUTPUT_RESERVATION;
    let policy = PrivateAuditPolicy {
        global_bytes: size,
        tenant_bytes: size,
        job_bytes: size,
        ..Default::default()
    };
    let gate = Arc::new(Barrier::new(2));
    let other = gate.clone();
    let first = std::thread::spawn(move || {
        other.wait();
        reserve(&a, &la, policy)
    });
    gate.wait();
    let second = reserve(&b, &lb, policy);
    let first = first.join().unwrap();
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    assert!(matches!(first, Err(Error::Capacity)) || matches!(second, Err(Error::Capacity)));
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls"), 1);
}

#[test]
fn unsent_release_and_normal_ttl_preserve_prompt_until_private_expiry() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let reservation = reserve(
        &store,
        &lease,
        PrivateAuditPolicy {
            retention_days: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let call = reservation.id().to_owned();
    store.release_suggestion_reservation(&reservation).unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT reserved_bytes FROM llm_private_blobs"),
        0
    );
    store.cancel(&tenant(), lease.id()).unwrap();
    f.clock.0.fetch_add(1000, Ordering::SeqCst);
    store.cleanup().unwrap();
    assert!(
        store
            .private_suggestion_prompt(&tenant(), lease.id(), &call)
            .is_ok()
    );
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM jobs"), 1);
    f.clock.0.fetch_add(86_400_000, Ordering::SeqCst);
    assert!(matches!(
        store.private_suggestion_prompt(&tenant(), lease.id(), &call),
        Err(Error::NotFound)
    ));
    store.cleanup().unwrap();
    for table in [
        "jobs",
        "attempts",
        "llm_jobs",
        "llm_calls",
        "llm_private_sessions",
        "llm_private_blobs",
    ] {
        assert_eq!(scalar(&f.db(), &format!("SELECT COUNT(*) FROM {table}")), 0);
    }
}

#[test]
fn restart_closes_old_owner_space_without_refunding_unknown_cost() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let r = reserve(&store, &lease, Default::default()).unwrap();
    let sent = store.mark_suggestion_sent(r).unwrap();
    let call = sent.id().to_owned();
    store.cancel(&tenant(), lease.id()).unwrap();
    assert_eq!(
        scalar(&f.db(), "SELECT reserved_bytes FROM llm_private_blobs"),
        PRIVATE_OUTPUT_RESERVATION as i64
    );
    let root = f
        .workspace
        .database_path()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    drop(store);
    let Fixture {
        _temp,
        workspace,
        clock,
        policy,
    } = f;
    drop(workspace);
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = JobStore::open(workspace, policy, clock).unwrap();
    let db = Connection::open(root.join("state/jobs.db")).unwrap();
    assert_eq!(
        scalar(&db, "SELECT reserved_bytes FROM llm_private_blobs"),
        0
    );
    assert_eq!(scalar(&db, "SELECT charged FROM llm_calls"), 100);
    assert!(
        store
            .private_suggestion_prompt(&tenant(), lease.id(), &call)
            .is_ok()
    );
    assert!(matches!(
        store.settle_suggestion_call(
            &sent,
            SuggestionUsage {
                input_tokens: 1,
                output_tokens: 1
            }
        ),
        Err(Error::StaleLease)
    ));
}

#[test]
fn prompt_bounds_unknown_fields_and_request_mismatch_fail_before_mutation() {
    let mut value: serde_json::Value = serde_json::from_slice(&bytes("x")).unwrap();
    value["authorization"] = serde_json::json!("never store headers");
    assert!(PrivateAuditPrompt::from_semantic_json(&serde_json::to_vec(&value).unwrap()).is_err());
    assert!(PrivateAuditPrompt::from_semantic_json(&vec![b'x'; PRIVATE_PROMPT_LIMIT + 1]).is_err());
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store);
    let mut wrong = request(0);
    wrong.request_digest = Digest::of(b"wrong");
    assert!(matches!(
        store.reserve_audited_suggestion_call(
            &lease,
            Default::default(),
            wrong,
            Default::default(),
            prompt()
        ),
        Err(Error::SuggestionConflict)
    ));
    assert_eq!(scalar(&f.db(), "SELECT COUNT(*) FROM llm_calls"), 0);
    let base = bytes("").len();
    let maximum = bytes(&"x".repeat(PRIVATE_PROMPT_LIMIT - base));
    assert_eq!(maximum.len(), PRIVATE_PROMPT_LIMIT);
    let p = PrivateAuditPrompt::from_semantic_json(&maximum).unwrap();
    let size = 512 + 4096 + PRIVATE_PROMPT_LIMIT as u64 + PRIVATE_OUTPUT_RESERVATION;
    assert_eq!(size, 500224);
    let policy = PrivateAuditPolicy {
        global_bytes: size,
        tenant_bytes: size,
        job_bytes: size,
        ..Default::default()
    };
    assert!(
        store
            .reserve_audited_suggestion_call(&lease, Default::default(), request(0), policy, p)
            .is_ok()
    );
}
