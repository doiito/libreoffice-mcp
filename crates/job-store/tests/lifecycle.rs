#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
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
impl TestClock {
    fn advance(&self, value: i64) {
        self.0.fetch_add(value, Ordering::SeqCst);
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: std::path::PathBuf,
    workspace: Arc<Workspace>,
    clock: Arc<TestClock>,
    policy: StorePolicy,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("workspace");
        let workspace = Arc::new(Workspace::open(&root).unwrap());
        Self {
            _temp: temp,
            root,
            workspace,
            clock: Arc::new(TestClock(AtomicI64::new(1_700_000_000_000))),
            policy: StorePolicy {
                max_active_jobs: 64,
                max_tenant_active_jobs: 64,
                max_storage_bytes: 10000,
                max_tenant_storage_bytes: 10000,
                lease_ms: 100,
                dedupe_ttl_ms: 50,
                result_ttl_ms: 100,
                artifact_ttl_ms: 500,
                audit_ttl_ms: 1000,
                ..Default::default()
            },
        }
    }
    fn connect(&self) -> JobStore {
        JobStore::open(
            self.workspace.clone(),
            self.policy.clone(),
            self.clock.clone(),
        )
        .unwrap()
    }
}
fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn json(value: &str) -> CanonicalJson {
    CanonicalJson::parse(value).unwrap()
}
fn request() -> Submission {
    Submission {
        tenant: tenant(),
        operation: Operation::Fill,
        input_digest: Digest::of(b"template"),
        engine_revision: Digest::of(b"engine-revision"),
        context: json(r#"{"schema":2,"prompt_revision":null,"policy":"strict"}"#),
        body: json(r#"{"values":{"amount":9007199254740993.005}}"#),
        idempotency_key: Some("client-key".into()),
        reserve_bytes: 50,
        timeout_ms: 1000,
    }
}

#[test]
fn canonical_json_rejects_duplicate_keys_and_preserves_exact_decimals() {
    assert_eq!(
        json(r#"{ "b": [9007199254740993.005,1e999], "a":"\u4e2d" }"#).as_str(),
        r#"{"a":"中","b":[9007199254740993.005,1e999]}"#
    );
    for input in [
        r#"{"a":1,"a":2}"#,
        r#"{"a":1,"\u0061":2}"#,
        r#"[{"x":{"y":1,"y":2}}]"#,
        "NaN",
        "1 2",
    ] {
        assert!(CanonicalJson::parse(input).is_err(), "{input}");
    }
    let spoof = json(r#"{"$serde_json::private::Number":"1"}"#);
    assert_ne!(spoof, json("1"));
    assert_ne!(json("1.0"), json("1"));
    assert!(!format!("{:?}", json(r#"{"secret":"private-value"}"#)).contains("private-value"));
}

#[test]
fn canonical_json_has_depth_node_and_byte_budgets() {
    assert!(CanonicalJson::parse(&format!("{}0{}", "[".repeat(65), "]".repeat(65))).is_err());
    assert!(CanonicalJson::parse(&format!("[{}0]", "0,".repeat(100000))).is_err());
    assert!(CanonicalJson::parse(&format!("\"{}\"", "x".repeat(MAX_JSON_BYTES))).is_err());
}

#[test]
fn idempotency_is_tenant_scoped_and_checks_all_request_context() {
    let f = Fixture::new();
    let store = f.connect();
    let first = store.enqueue(request()).unwrap();
    let reused = store.enqueue(request()).unwrap();
    assert!(reused.reused);
    assert_eq!(first.id, reused.id);
    for variant in 0..7 {
        let mut changed = request();
        match variant {
            0 => changed.input_digest = Digest::of(b"different template"),
            1 => changed.operation = Operation::Analyze,
            2 => changed.engine_revision = Digest::of(b"next-engine"),
            3 => changed.body = json(r#"{"values":{"amount":9007199254740993.006}}"#),
            4 => changed.context = json(r#"{"schema":3,"prompt_revision":"p2"}"#),
            5 => changed.timeout_ms += 1,
            _ => changed.reserve_bytes += 1,
        }
        assert!(matches!(
            store.enqueue(changed),
            Err(Error::IdempotencyConflict)
        ));
    }
    let mut other = request();
    other.tenant = TenantId::parse("tenant-b").unwrap();
    assert_ne!(store.enqueue(other).unwrap().id, first.id);
    let mut invalid = request();
    invalid.idempotency_key = Some("with space".into());
    assert!(matches!(store.enqueue(invalid), Err(Error::Invalid(_))));
}

#[test]
fn expired_idempotency_binding_creates_new_job_without_overwriting_result() {
    let f = Fixture::new();
    let store = f.connect();
    let first = store.enqueue(request()).unwrap();
    let lease = store.claim().unwrap().unwrap();
    store
        .succeed(&lease, &json(r#"{"ok":true}"#), None)
        .unwrap();
    f.clock.advance(50);
    let second = store.enqueue(request()).unwrap();
    assert!(!second.reused);
    assert_ne!(first.id, second.id);
    assert_eq!(
        store.get(&tenant(), &first.id).unwrap().state,
        JobState::Succeeded
    );
    assert_eq!(
        store.get(&tenant(), &first.id).unwrap().result.unwrap(),
        json(r#"{"ok":true}"#)
    );
}

#[test]
fn concurrent_submissions_reserve_queue_capacity_in_the_transaction() {
    let mut f = Fixture::new();
    f.policy.max_active_jobs = 1;
    f.policy.max_tenant_active_jobs = 1;
    let barrier = Arc::new(Barrier::new(8));
    let connections: Vec<_> = (0..8).map(|_| f.connect()).collect();
    let threads: Vec<_> = connections
        .into_iter()
        .map(|store| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut req = request();
                req.idempotency_key = None;
                barrier.wait();
                store.enqueue(req)
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|v| v.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|v| matches!(v, Err(Error::Capacity)))
            .count(),
        7
    );
}

#[test]
fn concurrent_idempotent_submissions_create_one_job_even_at_capacity() {
    let mut f = Fixture::new();
    f.policy.max_active_jobs = 1;
    f.policy.max_tenant_active_jobs = 1;
    let barrier = Arc::new(Barrier::new(8));
    let connections: Vec<_> = (0..8).map(|_| f.connect()).collect();
    let threads: Vec<_> = connections
        .into_iter()
        .map(|store| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store.enqueue(request()).unwrap()
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|v| !v.reused).count(), 1);
    assert!(results.iter().all(|v| v.id == results[0].id));
}

#[test]
fn concurrent_connections_cannot_claim_the_same_job() {
    let f = Fixture::new();
    let store = f.connect();
    store.enqueue(request()).unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let connections: Vec<_> = (0..8).map(|_| f.connect()).collect();
    let threads: Vec<_> = connections
        .into_iter()
        .map(|store| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store.claim().unwrap().is_some()
            })
        })
        .collect();
    assert_eq!(
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|claimed| *claimed)
            .count(),
        1
    );
}

#[test]
fn opening_another_connection_does_not_reclaim_live_owner() {
    let f = Fixture::new();
    let store = f.connect();
    let id = store.enqueue(request()).unwrap().id;
    let lease = store.claim().unwrap().unwrap();
    let other = f.connect();
    assert!(other.claim().unwrap().is_none());
    assert_eq!(other.get(&tenant(), &id).unwrap().state, JobState::Running);
    f.clock.advance(99);
    store.heartbeat(&lease, Stage::Computing).unwrap();
    f.clock.advance(50);
    assert_eq!(other.recover_expired_leases().unwrap(), 0);
    assert_eq!(store.get(&tenant(), &id).unwrap().stage, "computing");
    store.succeed(&lease, &json("{}"), None).unwrap();
}

#[test]
fn expired_leases_are_fenced_and_recovery_retries_only_once() {
    let f = Fixture::new();
    let store = f.connect();
    let id = store.enqueue(request()).unwrap().id;
    let first = store.claim().unwrap().unwrap();
    f.clock.advance(100);
    assert!(matches!(
        store.heartbeat(&first, Stage::Publishing),
        Err(Error::StaleLease)
    ));
    assert!(matches!(
        store.succeed(&first, &json("{}"), None),
        Err(Error::StaleLease)
    ));
    assert!(matches!(
        store.fail(&first, FailureCode::WorkerLost),
        Err(Error::StaleLease)
    ));
    assert_eq!(store.recover_expired_leases().unwrap(), 1);
    let second = store.claim().unwrap().unwrap();
    assert_eq!(second.attempt(), 2);
    assert!(matches!(
        store.succeed(&first, &json("{}"), None),
        Err(Error::StaleLease)
    ));
    f.clock.advance(100);
    assert_eq!(store.recover_expired_leases().unwrap(), 1);
    assert_eq!(store.recover_expired_leases().unwrap(), 0);
    assert!(store.claim().unwrap().is_none());
    let view = store.get(&tenant(), &id).unwrap();
    assert_eq!(view.state, JobState::Failed);
    assert_eq!(view.attempt, 2);
    assert_eq!(view.error_code.as_deref(), Some("WORKER_LOST"));
    assert_eq!(
        store
            .audit_page(&tenant(), &id, 0, 100)
            .unwrap()
            .iter()
            .filter(|v| v.event == "retry_queued")
            .count(),
        1
    );
}

#[test]
fn failure_retry_policy_does_not_retry_input_errors_or_timeouts() {
    for code in [
        FailureCode::InvalidInput,
        FailureCode::EngineFailure,
        FailureCode::Timeout,
        FailureCode::DocumentConflict,
        FailureCode::UnsupportedDocument,
        FailureCode::OutputLimit,
    ] {
        let f = Fixture::new();
        let store = f.connect();
        store.enqueue(request()).unwrap();
        let lease = store.claim().unwrap().unwrap();
        assert_eq!(store.fail(&lease, code).unwrap(), JobState::Failed);
        assert!(store.claim().unwrap().is_none());
    }
    let f = Fixture::new();
    let store = f.connect();
    store.enqueue(request()).unwrap();
    let first = store.claim().unwrap().unwrap();
    assert_eq!(
        store.fail(&first, FailureCode::WorkerCrashed).unwrap(),
        JobState::Queued
    );
    let second = store.claim().unwrap().unwrap();
    assert_eq!(
        store
            .fail(&second, FailureCode::TemporarilyUnavailable)
            .unwrap(),
        JobState::Failed
    );
}

#[test]
fn cancellation_fences_all_worker_updates_and_queued_jobs_can_be_cancelled() {
    let f = Fixture::new();
    let store = f.connect();
    let id = store.enqueue(request()).unwrap().id;
    assert_eq!(store.cancel(&tenant(), &id).unwrap(), JobState::Cancelled);
    assert!(store.claim().unwrap().is_none());
    f.clock.advance(50);
    let id = store.enqueue(request()).unwrap().id;
    let lease = store.claim().unwrap().unwrap();
    store.cancel(&tenant(), &id).unwrap();
    assert!(matches!(
        store.heartbeat(&lease, Stage::Publishing),
        Err(Error::StaleLease)
    ));
    assert!(matches!(
        store.succeed(&lease, &json("{}"), None),
        Err(Error::StaleLease)
    ));
    assert!(matches!(
        store.fail(&lease, FailureCode::WorkerLost),
        Err(Error::StaleLease)
    ));
    assert_eq!(store.cancel(&tenant(), &id).unwrap(), JobState::Cancelled);
}

#[test]
fn artifact_media_type_is_durable_and_cannot_relabel_non_document_jobs() {
    let f = Fixture::new();
    let store = f.connect();
    store.enqueue(request()).unwrap();
    let lease = store.claim().unwrap().unwrap();
    assert!(matches!(
        store.succeed_with_media(&lease, &json("{}"), None, "application/x-ndjson"),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        store.succeed_with_media(&lease, &json("{}"), None, "text/html"),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        store.status(&tenant(), lease.id()).unwrap().state,
        JobState::Running
    );
    store.fail(&lease, FailureCode::InvalidInput).unwrap();
    let mut doc = request();
    doc.operation = Operation::Document;
    doc.idempotency_key = None;
    let id = store.enqueue(doc).unwrap().id;
    let lease = store.claim().unwrap().unwrap();
    let artifact = f
        .workspace
        .tenant(&tenant())
        .unwrap()
        .publish_artifact(b"{}\n", 64)
        .unwrap();
    store
        .succeed_with_media(&lease, &json("{}"), Some(&artifact), "application/x-ndjson")
        .unwrap();
    drop(store);
    let reopened = f.connect();
    assert_eq!(
        reopened.artifact(&tenant(), &id).unwrap().media_type,
        "application/x-ndjson"
    );
}

#[test]
fn success_and_cancel_race_has_exactly_one_terminal_outcome() {
    let f = Fixture::new();
    let first = Arc::new(f.connect());
    let second = Arc::new(f.connect());
    for _ in 0..16 {
        let mut req = request();
        req.idempotency_key = None;
        let id = first.enqueue(req).unwrap().id;
        let lease = first.claim().unwrap().unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let other = second.clone();
        let thread_id = id.clone();
        let thread_barrier = barrier.clone();
        let thread = std::thread::spawn(move || {
            thread_barrier.wait();
            other.cancel(&tenant(), &thread_id).unwrap()
        });
        barrier.wait();
        let outcome = first.succeed(&lease, &json("{}"), None);
        let cancellation = thread.join().unwrap();
        let state = first.get(&tenant(), &id).unwrap().state;
        match state {
            JobState::Succeeded => {
                assert!(outcome.is_ok());
                assert_eq!(cancellation, JobState::Succeeded);
            }
            JobState::Cancelled => {
                assert!(matches!(outcome, Err(Error::StaleLease)));
                assert_eq!(cancellation, JobState::Cancelled);
            }
            _ => panic!("unexpected outcome {state:?}"),
        }
        let events = first.audit_page(&tenant(), &id, 0, 100).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|v| matches!(v.event.as_str(), "succeeded" | "cancelled"))
                .count(),
            1
        );
    }
}

#[test]
fn artifact_visibility_requires_a_committed_success_and_tenant_match() {
    let f = Fixture::new();
    let store = f.connect();
    let id = store.enqueue(request()).unwrap().id;
    let lease = store.claim().unwrap().unwrap();
    let artifact = f
        .workspace
        .tenant(&tenant())
        .unwrap()
        .publish_artifact(b"output", 100)
        .unwrap();
    assert!(matches!(
        store.artifact(&tenant(), &id),
        Err(Error::NotFound)
    ));
    store
        .succeed(&lease, &json(r#"{"filled":1}"#), Some(&artifact))
        .unwrap();
    assert_eq!(store.artifact(&tenant(), &id).unwrap().id, *artifact.id());
    assert_eq!(store.cancel(&tenant(), &id).unwrap(), JobState::Succeeded);
    let other = TenantId::parse("tenant-b").unwrap();
    assert!(matches!(store.get(&other, &id), Err(Error::NotFound)));
    assert!(matches!(store.cancel(&other, &id), Err(Error::NotFound)));
    assert!(matches!(store.artifact(&other, &id), Err(Error::NotFound)));
    assert!(matches!(
        store.audit_page(&other, &id, 0, 100),
        Err(Error::NotFound)
    ));
}

#[test]
fn foreign_or_oversize_publications_cannot_be_committed() {
    let f = Fixture::new();
    let store = f.connect();
    store.enqueue(request()).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let foreign = f
        .workspace
        .tenant(&TenantId::parse("other").unwrap())
        .unwrap()
        .publish_artifact(b"x", 100)
        .unwrap();
    assert!(matches!(
        store.succeed(&lease, &json("{}"), Some(&foreign)),
        Err(Error::Invalid(_))
    ));
    let other = Fixture::new();
    let foreign = other
        .workspace
        .tenant(&tenant())
        .unwrap()
        .publish_artifact(b"x", 100)
        .unwrap();
    assert!(matches!(
        store.succeed(&lease, &json("{}"), Some(&foreign)),
        Err(Error::Invalid(_))
    ));
    let large = f
        .workspace
        .tenant(&tenant())
        .unwrap()
        .publish_artifact(&[0; 51], 100)
        .unwrap();
    assert!(matches!(
        store.succeed(&lease, &json("{}"), Some(&large)),
        Err(Error::Invalid(_))
    ));
    store.succeed(&lease, &json("{}"), None).unwrap();
}

#[test]
fn independent_result_artifact_and_audit_retention_use_clock_without_waiting() {
    let f = Fixture::new();
    let store = f.connect();
    let id = store.enqueue(request()).unwrap().id;
    let lease = store.claim().unwrap().unwrap();
    let tenant_workspace = f.workspace.tenant(&tenant()).unwrap();
    let artifact = tenant_workspace
        .publish_artifact(b"retained output", 100)
        .unwrap();
    store
        .succeed(
            &lease,
            &json(r#"{"filled":"secret value"}"#),
            Some(&artifact),
        )
        .unwrap();
    f.clock.advance(100);
    assert_eq!(store.get(&tenant(), &id).unwrap().state, JobState::Expired);
    assert!(store.get(&tenant(), &id).unwrap().result.is_none());
    assert!(matches!(
        store.artifact(&tenant(), &id),
        Err(Error::Expired)
    ));
    let cleanup = store.cleanup().unwrap();
    assert_eq!(cleanup.results_expired, 1);
    assert_eq!(cleanup.artifacts_queued, 0);
    assert_eq!(
        tenant_workspace
            .read_artifact(artifact.id(), artifact.digest(), 100)
            .unwrap(),
        b"retained output"
    );
    assert!(
        store
            .audit_page(&tenant(), &id, 0, 100)
            .unwrap()
            .iter()
            .any(|v| v
                .payload
                .as_ref()
                .is_some_and(|p| p.as_str().contains("secret value")))
    );
    f.clock.advance(400);
    assert_eq!(store.cleanup().unwrap().artifacts_queued, 1);
    let deletion = store.artifact_deletions(100).unwrap().pop().unwrap();
    store.delete_artifact(&deletion).unwrap();
    assert!(
        tenant_workspace
            .read_artifact(artifact.id(), artifact.digest(), 100)
            .is_err()
    );
    assert!(store.artifact_deletions(100).unwrap().is_empty());
    f.clock.advance(500);
    let summary = store.cleanup().unwrap();
    assert_eq!(summary.audits_deleted, 3);
    assert_eq!(summary.jobs_deleted, 1);
    assert!(matches!(store.get(&tenant(), &id), Err(Error::NotFound)));
}

#[test]
fn concurrent_gc_connections_queue_each_expired_artifact_once() {
    let f = Fixture::new();
    let store = f.connect();
    let files = f.workspace.tenant(&tenant()).unwrap();
    for index in 0..3 {
        let mut submission = request();
        submission.idempotency_key = Some(format!("concurrent-gc-{index}"));
        store.enqueue(submission).unwrap();
        let lease = store.claim().unwrap().unwrap();
        let receipt = files.publish_artifact(b"gc", 100).unwrap();
        store.succeed(&lease, &json("{}"), Some(&receipt)).unwrap();
    }
    let stores: Vec<_> = (0..8).map(|_| f.connect()).collect();
    let gate = Arc::new(Barrier::new(stores.len()));
    f.clock.advance(500);
    let newly_queued = std::thread::scope(|scope| {
        let threads: Vec<_> = stores
            .into_iter()
            .map(|store| {
                let gate = gate.clone();
                scope.spawn(move || {
                    gate.wait();
                    store.cleanup().unwrap().artifacts_queued
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .sum::<usize>()
    });
    assert_eq!(newly_queued, 3);
    assert_eq!(store.artifact_deletions(100).unwrap().len(), 3);
    assert_eq!(store.cleanup().unwrap().artifacts_queued, 0);
    for row in store.artifact_deletions(100).unwrap() {
        store.delete_artifact(&row).unwrap();
    }
    assert!(store.artifact_deletions(100).unwrap().is_empty());
}

#[test]
fn quota_accounts_for_reservations_cas_and_artifacts_until_unlinked() {
    let mut f = Fixture::new();
    f.policy.max_storage_bytes = 100;
    f.policy.max_tenant_storage_bytes = 100;
    let store = f.connect();
    let workspace = f.workspace.tenant(&tenant()).unwrap();
    let digest = workspace.put_cas(&[1; 50], 100).unwrap();
    let alias = InboxName::parse("模板.docx").unwrap();
    store
        .register_template(&tenant(), &alias, &digest, 100)
        .unwrap();
    store
        .register_template(
            &tenant(),
            &InboxName::parse("same-content.docx").unwrap(),
            &digest,
            100,
        )
        .unwrap();
    assert_eq!(store.resolve_template(&tenant(), &alias).unwrap(), digest);
    let id = store.enqueue(request()).unwrap().id;
    let mut next = request();
    next.idempotency_key = None;
    assert!(matches!(store.enqueue(next), Err(Error::Capacity)));
    let lease = store.claim().unwrap().unwrap();
    let output = workspace.publish_artifact(&[2; 50], 100).unwrap();
    store.succeed(&lease, &json("{}"), Some(&output)).unwrap();
    f.clock.advance(500);
    store.cleanup().unwrap();
    let mut next = request();
    next.idempotency_key = None;
    assert!(matches!(store.enqueue(next), Err(Error::Capacity)));
    store
        .delete_artifact(&store.artifact_deletions(100).unwrap().pop().unwrap())
        .unwrap();
    let mut next = request();
    next.idempotency_key = None;
    store.enqueue(next).unwrap();
    assert_eq!(store.get(&tenant(), &id).unwrap().state, JobState::Expired);
}

#[test]
fn audit_pagination_does_not_leak_other_tenant_or_payload_in_debug() {
    let f = Fixture::new();
    let store = f.connect();
    let id = store.enqueue(request()).unwrap().id;
    let lease = store.claim().unwrap().unwrap();
    store.succeed(&lease, &json("{}"), None).unwrap();
    let first = store.audit_page(&tenant(), &id, 0, 1).unwrap();
    assert_eq!(first.len(), 1);
    let remaining = store
        .audit_page(&tenant(), &id, first[0].sequence, 2)
        .unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(store.audit_page(&tenant(), &id, 0, 1001).is_err());
    assert!(store.audit_page(&tenant(), &id, -1, 10).is_err());
}

#[test]
fn policy_and_schema_are_validated_instead_of_silently_migrated() {
    let f = Fixture::new();
    let store = f.connect();
    drop(store);
    let mut changed = f.policy.clone();
    changed.max_storage_bytes += 1;
    assert!(matches!(
        JobStore::open(f.workspace.clone(), changed, f.clock.clone()),
        Err(Error::PolicyMismatch)
    ));
    let database = rusqlite::Connection::open(f.workspace.database_path()).unwrap();
    database.pragma_update(None, "user_version", 99).unwrap();
    drop(database);
    assert!(matches!(
        JobStore::open(f.workspace.clone(), f.policy.clone(), f.clock.clone()),
        Err(Error::Corrupt)
    ));
}

#[test]
fn database_is_wal_full_and_private_on_disk() {
    let f = Fixture::new();
    let store = f.connect();
    let health = store.health().unwrap();
    assert!(
        health.wal
            && health.full_sync
            && health.foreign_keys
            && health.trusted_schema_disabled
            && health.quick_check_ok
    );
    assert_eq!(health.schema_version, 10);
    let database = rusqlite::Connection::open(f.workspace.database_path()).unwrap();
    let mode: String = database
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let integrity: String = database
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for entry in std::fs::read_dir(f.root.join("state")).unwrap() {
            assert_eq!(entry.unwrap().metadata().unwrap().mode() & 0o077, 0);
        }
    }
}

#[test]
fn deletion_pages_rotate_past_failed_objects_and_wrap_after_removal() {
    let f = Fixture::new();
    let store = f.connect();
    let tenant_workspace = f.workspace.tenant(&tenant()).unwrap();
    for index in 0..3 {
        let mut submission = request();
        submission.idempotency_key = Some(format!("gc-page-{index}"));
        submission.body = json(&format!("{{\"index\":{index}}}"));
        store.enqueue(submission).unwrap();
        let lease = store.claim().unwrap().unwrap();
        let artifact = tenant_workspace.publish_artifact(b"gc", 100).unwrap();
        store.succeed(&lease, &json("{}"), Some(&artifact)).unwrap();
    }
    f.clock.advance(500);
    store.cleanup().unwrap();
    let rows = store.artifact_deletions(100).unwrap();
    assert_eq!(rows.len(), 3);
    let rotated = store
        .artifact_deletions_after(Some(&rows[0].id), 100)
        .unwrap();
    assert_eq!(
        rotated.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
        [
            rows[1].id.as_str(),
            rows[2].id.as_str(),
            rows[0].id.as_str()
        ]
    );
    store.delete_artifact(&rows[1]).unwrap();
    let page = store
        .artifact_deletions_after(Some(&rows[1].id), 1)
        .unwrap();
    assert_eq!(page[0].id, rows[2].id);
    let wrapped = store
        .artifact_deletions_after(Some(&rows[2].id), 1)
        .unwrap();
    assert_eq!(wrapped[0].id, rows[0].id);
}
