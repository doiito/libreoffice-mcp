#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, TenantId, Workspace};
use rusqlite::{Connection, params};
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicI64, Ordering},
};

const DAY: i64 = 86_400_000;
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
        let workspace = Arc::new(
            Workspace::open(&temp.path().canonicalize().unwrap().join("workspace")).unwrap(),
        );
        Self {
            _temp: temp,
            workspace,
            clock: Arc::new(TestClock(AtomicI64::new(20_000 * DAY + 10_000))),
            policy: StorePolicy {
                lease_ms: 1000,
                dedupe_ttl_ms: 10,
                result_ttl_ms: 10,
                artifact_ttl_ms: 10,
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
    fn lease(&self, store: &JobStore, name: &str) -> Lease {
        store
            .enqueue(Submission {
                tenant: tenant(name),
                operation: Operation::Fill,
                input_digest: Digest::of(b"template"),
                engine_revision: Digest::of(b"engine"),
                context: json(),
                body: json(),
                idempotency_key: None,
                reserve_bytes: 100,
                timeout_ms: 300000,
            })
            .unwrap();
        store.claim().unwrap().unwrap()
    }
    fn advance(&self, n: i64) {
        self.clock.0.fetch_add(n, Ordering::SeqCst);
    }
}
fn tenant(name: &str) -> TenantId {
    TenantId::parse(name).unwrap()
}
fn json() -> CanonicalJson {
    CanonicalJson::parse("{}").unwrap()
}
fn policy() -> SuggestionBudgetPolicy {
    SuggestionBudgetPolicy {
        max_job_tokens: 1000,
        daily_tokens: 1000,
        ..Default::default()
    }
}
fn request(batch: u32, attempt: u32, n: u64) -> SuggestionCallRequest {
    SuggestionCallRequest {
        execution_digest: Digest::of(b"fixed execution"),
        request_digest: Digest::of(format!("batch-{batch}").as_bytes()),
        batch,
        attempt,
        reserved_tokens: n,
    }
}
fn usage(input_tokens: u64, output_tokens: u64) -> SuggestionUsage {
    SuggestionUsage {
        input_tokens,
        output_tokens,
    }
}
fn view(store: &JobStore, lease: &Lease) -> SuggestionBudgetView {
    store.suggestion_budget(lease.tenant(), lease.id()).unwrap()
}

#[test]
fn valid_receipt_is_idempotent_and_conflicting_receipt_cannot_refund() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let r = store
        .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
        .unwrap();
    assert_eq!(view(&store, &lease).job_charged_tokens, 100);
    assert!(matches!(
        store.succeed(&lease, &json(), None),
        Err(Error::SuggestionPending)
    ));
    let plan = f
        .workspace
        .tenant(lease.tenant())
        .unwrap()
        .plan_artifact(b"result", 100)
        .unwrap();
    assert!(matches!(
        store.prepare_publication(&lease, &plan),
        Err(Error::SuggestionPending)
    ));
    let sent = store.mark_suggestion_sent(r).unwrap();
    store.settle_suggestion_call(&sent, usage(20, 10)).unwrap();
    store.settle_suggestion_call(&sent, usage(20, 10)).unwrap();
    assert!(matches!(
        store.settle_suggestion_call(&sent, usage(1, 1)),
        Err(Error::SuggestionConflict)
    ));
    store
        .mark_suggestion_unknown(&sent, SuggestionUnknownReason::Protocol)
        .unwrap();
    assert_eq!(view(&store, &lease).job_charged_tokens, 30);
    assert_eq!(view(&store, &lease).unknown_calls, 0);
    store.succeed(&lease, &json(), None).unwrap();
    let events = store
        .audit_page(lease.tenant(), lease.id(), 0, 100)
        .unwrap();
    assert_eq!(
        events.iter().filter(|e| e.event == "llm_settled").count(),
        1
    );
    assert!(
        events
            .iter()
            .filter(|e| e.event.starts_with("llm_"))
            .all(|e| e.payload.is_none())
    );
    assert!(matches!(
        store.suggestion_budget(&tenant("tenant-b"), lease.id()),
        Err(Error::NotFound)
    ));
    drop(store);
    assert!(f.open().health().unwrap().quick_check_ok);
}

#[test]
fn unknown_cost_survives_cancel_and_late_receipt_only_changes_cost() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    store
        .mark_suggestion_unknown(&sent, SuggestionUnknownReason::Timeout)
        .unwrap();
    store
        .mark_suggestion_unknown(&sent, SuggestionUnknownReason::Transport)
        .unwrap();
    store.cancel(lease.tenant(), lease.id()).unwrap();
    assert_eq!(view(&store, &lease).job_charged_tokens, 100);
    assert_eq!(view(&store, &lease).unknown_calls, 1);
    store.settle_suggestion_call(&sent, usage(20, 10)).unwrap();
    assert_eq!(view(&store, &lease).job_charged_tokens, 30);
    assert_eq!(
        store.get(lease.tenant(), lease.id()).unwrap().state,
        JobState::Cancelled
    );
    assert!(matches!(
        store.succeed(&lease, &json(), None),
        Err(Error::StaleLease)
    ));
}

#[test]
fn release_is_idempotent_cannot_send_and_retries_are_bounded_and_bound() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let r = store
        .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
        .unwrap();
    assert!(matches!(
        store.reserve_suggestion_call(&lease, policy(), request(0, 1, 100)),
        Err(Error::SuggestionConflict)
    ));
    assert!(matches!(
        store.reserve_suggestion_call(&lease, policy(), request(0, 2, 100)),
        Err(Error::SuggestionConflict)
    ));
    store.release_suggestion_reservation(&r).unwrap();
    store.release_suggestion_reservation(&r).unwrap();
    assert!(matches!(
        store.mark_suggestion_sent(r),
        Err(Error::SuggestionConflict)
    ));
    let mut changed = request(0, 2, 100);
    changed.request_digest = Digest::of(b"different");
    assert!(matches!(
        store.reserve_suggestion_call(&lease, policy(), changed),
        Err(Error::SuggestionConflict)
    ));
    for attempt in 2..=3 {
        let r = store
            .reserve_suggestion_call(&lease, policy(), request(0, attempt, 100))
            .unwrap();
        store.release_suggestion_reservation(&r).unwrap();
    }
    assert!(matches!(
        store.reserve_suggestion_call(&lease, policy(), request(0, 4, 100)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(view(&store, &lease).job_charged_tokens, 0);
}

#[test]
fn each_provider_retry_reserves_again_and_unknown_is_never_refunded() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    for attempt in 1..=3 {
        let sent = store
            .mark_suggestion_sent(
                store
                    .reserve_suggestion_call(&lease, policy(), request(0, attempt, 100))
                    .unwrap(),
            )
            .unwrap();
        store
            .mark_suggestion_unknown(&sent, SuggestionUnknownReason::Transport)
            .unwrap();
    }
    assert_eq!(view(&store, &lease).job_charged_tokens, 300);
    assert_eq!(view(&store, &lease).unknown_calls, 3);
    assert_eq!(
        store
            .fail(&lease, FailureCode::TemporarilyUnavailable)
            .unwrap(),
        JobState::Failed
    );
    assert_eq!(
        store
            .get(lease.tenant(), lease.id())
            .unwrap()
            .error_code
            .as_deref(),
        Some("LLM_EXECUTION_UNCERTAIN")
    );
    assert!(store.claim().unwrap().is_none());
}

#[test]
fn overage_is_recorded_fully_and_blocks_both_publication_guards_but_allows_preview() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    store
        .settle_suggestion_call(&sent, usage(1_000_000, 2))
        .unwrap();
    let v = view(&store, &lease);
    assert_eq!(v.job_charged_tokens, 1_000_002);
    assert!(v.preview_only);
    assert!(matches!(
        store.reserve_suggestion_call(&lease, policy(), request(1, 1, 1)),
        Err(Error::SuggestionBudget)
    ));
    let files = f.workspace.tenant(lease.tenant()).unwrap();
    let plan = files.plan_artifact(b"result", 100).unwrap();
    assert!(matches!(
        store.prepare_publication(&lease, &plan),
        Err(Error::SuggestionBudget)
    ));
    let artifact = files.publish_planned(&plan, b"result", 100).unwrap();
    assert!(matches!(
        store.succeed(&lease, &json(), Some(&artifact)),
        Err(Error::SuggestionBudget)
    ));
    store.succeed(&lease, &json(), None).unwrap();
    assert!(matches!(
        store.artifact(lease.tenant(), lease.id()),
        Err(Error::NotFound)
    ));
}

#[test]
fn another_jobs_day_overage_blocks_admitted_but_unsent_call_and_stays_sticky() {
    let f = Fixture::new();
    let store = f.open();
    let a = f.lease(&store, "tenant-a");
    let b = f.lease(&store, "tenant-a");
    let p = SuggestionBudgetPolicy {
        daily_tokens: 200,
        ..policy()
    };
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&a, p, request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    let waiting = store
        .reserve_suggestion_call(&b, p, request(0, 1, 100))
        .unwrap();
    store.settle_suggestion_call(&sent, usage(200, 1)).unwrap();
    assert!(view(&store, &b).preview_only);
    assert!(matches!(
        store.mark_suggestion_sent(waiting),
        Err(Error::SuggestionBudget)
    ));
    assert_eq!(view(&store, &b).pending_calls, 0);
    assert_eq!(view(&store, &b).job_charged_tokens, 0);
    store.cancel(b.tenant(), b.id()).unwrap();
    assert_eq!(view(&store, &a).current_day_charged_tokens, 201);
    let c = f.lease(&store, "tenant-b");
    assert!(
        store
            .reserve_suggestion_call(&c, p, request(0, 1, 100))
            .is_ok()
    );
}

#[test]
fn combined_day_overage_remains_sticky_after_late_valid_refund() {
    let f = Fixture::new();
    let store = f.open();
    let a = f.lease(&store, "tenant-a");
    let b = f.lease(&store, "tenant-a");
    let p = SuggestionBudgetPolicy {
        daily_tokens: 200,
        ..policy()
    };
    let sent_a = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&a, p, request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    let sent_b = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&b, p, request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    store
        .settle_suggestion_call(&sent_a, usage(101, 0))
        .unwrap();
    store
        .mark_suggestion_unknown(&sent_b, SuggestionUnknownReason::Transport)
        .unwrap();
    store.settle_suggestion_call(&sent_b, usage(1, 0)).unwrap();
    assert_eq!(view(&store, &b).current_day_charged_tokens, 102);
    assert!(view(&store, &b).preview_only);
    let c = f.lease(&store, "tenant-a");
    assert!(matches!(
        store.reserve_suggestion_call(&c, p, request(0, 1, 1)),
        Err(Error::SuggestionBudget)
    ));
}

#[test]
fn concurrent_connections_cannot_overspend_daily_budget() {
    let f = Fixture::new();
    let store = f.open();
    let a = f.lease(&store, "tenant-a");
    let b = f.lease(&store, "tenant-a");
    let other = f.open();
    let barrier = Arc::new(Barrier::new(2));
    let p = SuggestionBudgetPolicy {
        daily_tokens: 100,
        ..policy()
    };
    let results = std::thread::scope(|scope| {
        let barrier_a = barrier.clone();
        let store_ref = &store;
        let first = scope.spawn(move || {
            barrier_a.wait();
            store_ref.reserve_suggestion_call(&a, p, request(0, 1, 80))
        });
        let second = scope.spawn(move || {
            barrier.wait();
            other.reserve_suggestion_call(&b, p, request(0, 1, 80))
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Error::SuggestionBudget)))
            .count(),
        1
    );
    assert_eq!(
        f.db()
            .query_row("SELECT charged FROM llm_days", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        80
    );
}

#[test]
fn concurrent_batches_cannot_overspend_job_budget() {
    let f = Fixture::new();
    let store = f.open();
    let other = f.open();
    let lease = f.lease(&store, "tenant-a");
    let p = SuggestionBudgetPolicy {
        max_job_tokens: 100,
        ..policy()
    };
    let barrier = Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            store.reserve_suggestion_call(&lease, p, request(0, 1, 80))
        });
        let b = scope.spawn(|| {
            barrier.wait();
            other.reserve_suggestion_call(&lease, p, request(1, 1, 80))
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(u32::from(a.is_ok()) + u32::from(b.is_ok()), 1);
    assert_eq!(view(&store, &lease).job_charged_tokens, 80);
}

#[test]
fn cancellation_and_network_admission_are_serialized_without_refund_after_send() {
    for _ in 0..12 {
        let f = Fixture::new();
        let store = f.open();
        let other = f.open();
        let lease = f.lease(&store, "tenant-a");
        let reservation = store
            .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
            .unwrap();
        let barrier = Barrier::new(2);
        let sent = std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                barrier.wait();
                store.mark_suggestion_sent(reservation)
            });
            let cancel = scope.spawn(|| {
                barrier.wait();
                other.cancel(lease.tenant(), lease.id())
            });
            cancel.join().unwrap().unwrap();
            sender.join().unwrap()
        });
        let v = view(&store, &lease);
        if sent.is_ok() {
            assert_eq!(v.job_charged_tokens, 100);
            assert_eq!(v.unknown_calls, 1);
        } else {
            assert_eq!(v.job_charged_tokens, 0);
            assert_eq!(v.unknown_calls, 0);
        }
        assert_eq!(v.pending_calls, 0);
    }
}

#[test]
fn expired_unsent_lease_requeues_safely_but_sent_or_settled_lease_never_replays() {
    for state in ["reserved", "sent", "settled"] {
        let f = Fixture::new();
        let store = f.open();
        let lease = f.lease(&store, "tenant-a");
        let reservation = store
            .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
            .unwrap();
        if state != "reserved" {
            let sent = store.mark_suggestion_sent(reservation).unwrap();
            if state == "settled" {
                store.settle_suggestion_call(&sent, usage(20, 0)).unwrap();
            }
        }
        f.advance(1001);
        assert_eq!(store.recover_expired_leases().unwrap(), 1);
        if state == "reserved" {
            assert_eq!(view(&store, &lease).job_charged_tokens, 0);
            let retry = store.claim().unwrap().unwrap();
            assert_eq!(retry.attempt(), 2);
            assert!(
                store
                    .reserve_suggestion_call(&retry, policy(), request(0, 1, 100))
                    .is_ok()
            );
        } else {
            assert_eq!(
                store.get(lease.tenant(), lease.id()).unwrap().state,
                JobState::Failed
            );
            assert!(store.claim().unwrap().is_none());
            assert_eq!(
                view(&store, &lease).job_charged_tokens,
                if state == "settled" { 20 } else { 100 }
            );
        }
    }
}

#[test]
fn open_another_connection_does_not_recover_current_process_calls() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    let other = f.open();
    assert_eq!(view(&other, &lease).pending_calls, 1);
    other.settle_suggestion_call(&sent, usage(20, 10)).unwrap();
    assert_eq!(view(&store, &lease).job_charged_tokens, 30);
}

#[test]
fn daily_policy_execution_and_job_limit_cannot_be_reset_by_a_new_connection() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let r = store
        .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
        .unwrap();
    store.release_suggestion_reservation(&r).unwrap();
    let other = f.open();
    assert!(matches!(
        other.reserve_suggestion_call(
            &lease,
            SuggestionBudgetPolicy {
                daily_tokens: 2000,
                ..policy()
            },
            request(1, 1, 100)
        ),
        Err(Error::PolicyMismatch)
    ));
    assert!(matches!(
        other.reserve_suggestion_call(
            &lease,
            SuggestionBudgetPolicy {
                max_job_tokens: 2000,
                ..policy()
            },
            request(1, 1, 100)
        ),
        Err(Error::SuggestionConflict)
    ));
    let mut changed = request(1, 1, 100);
    changed.execution_digest = Digest::of(b"different execution");
    assert!(matches!(
        other.reserve_suggestion_call(&lease, policy(), changed),
        Err(Error::SuggestionConflict)
    ));
}

#[test]
fn utc_rollover_does_not_reset_job_total_and_old_reservation_cannot_send_today() {
    let f = Fixture::new();
    f.clock.0.store(20_001 * DAY - 1, Ordering::SeqCst);
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let p = SuggestionBudgetPolicy {
        max_job_tokens: 200,
        ..policy()
    };
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, p, request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    store.settle_suggestion_call(&sent, usage(100, 0)).unwrap();
    let old = store
        .reserve_suggestion_call(&lease, p, request(1, 1, 100))
        .unwrap();
    f.advance(2);
    assert!(matches!(
        store.mark_suggestion_sent(old),
        Err(Error::SuggestionConflict)
    ));
    assert!(matches!(
        store.reserve_suggestion_call(&lease, p, request(2, 1, 1)),
        Err(Error::SuggestionBudget)
    ));
    // Cancel releases the unsent call but preserves yesterday's known usage.
    store.cancel(lease.tenant(), lease.id()).unwrap();
    assert_eq!(view(&store, &lease).job_charged_tokens, 100);
    assert_eq!(view(&store, &lease).current_day_token_limit, None);
    let next = f.lease(&store, "tenant-a");
    assert!(
        store
            .reserve_suggestion_call(
                &next,
                SuggestionBudgetPolicy {
                    daily_tokens: 2000,
                    ..policy()
                },
                request(0, 1, 100)
            )
            .is_ok()
    );
}

#[test]
fn calls_have_real_metadata_quota_and_row_limits_even_when_released() {
    let mut f = Fixture::new();
    f.policy.max_storage_bytes = 5731;
    f.policy.max_tenant_storage_bytes = 5731;
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    // 100 job bytes + 4096 call + 1024 ledger job + 512 day = 5732.
    assert!(matches!(
        store.reserve_suggestion_call(&lease, policy(), request(0, 1, 1)),
        Err(Error::Capacity)
    ));
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM llm_days", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let f = Fixture::new();
    let store = f.open();
    let a = f.lease(&store, "tenant-a");
    let p = SuggestionBudgetPolicy {
        max_retained_calls_global: 2,
        max_retained_calls_per_tenant: 1,
        ..policy()
    };
    let r = store
        .reserve_suggestion_call(&a, p, request(0, 1, 1))
        .unwrap();
    store.release_suggestion_reservation(&r).unwrap();
    assert!(matches!(
        store.reserve_suggestion_call(&a, p, request(1, 1, 1)),
        Err(Error::Capacity)
    ));
    let b = f.lease(&store, "tenant-b");
    assert!(
        store
            .reserve_suggestion_call(&b, p, request(0, 1, 1))
            .is_ok()
    );
    let c = f.lease(&store, "tenant-c");
    assert!(matches!(
        store.reserve_suggestion_call(&c, p, request(0, 1, 1)),
        Err(Error::Capacity)
    ));
}

#[test]
fn cleanup_never_refunds_current_day_after_job_and_call_history_expire() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let p = SuggestionBudgetPolicy {
        daily_tokens: 100,
        ..policy()
    };
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, p, request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    store.settle_suggestion_call(&sent, usage(100, 0)).unwrap();
    store.succeed(&lease, &json(), None).unwrap();
    f.advance(101);
    assert_eq!(store.cleanup().unwrap().jobs_deleted, 1);
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM llm_calls", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        f.db()
            .query_row("SELECT charged FROM llm_days", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        100
    );
    let next = f.lease(&store, "tenant-a");
    assert!(matches!(
        store.reserve_suggestion_call(&next, p, request(0, 1, 1)),
        Err(Error::SuggestionBudget)
    ));
    store.cancel(next.tenant(), next.id()).unwrap();
    f.advance(DAY);
    store.cleanup().unwrap();
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM llm_days", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
    let next = f.lease(&store, "tenant-a");
    assert!(
        store
            .reserve_suggestion_call(&next, p, request(0, 1, 100))
            .is_ok()
    );
}

#[test]
fn invalid_usage_never_changes_charge_and_current_schema_detects_counter_corruption() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    for bad in [usage(0, 0), usage(u64::MAX, 1), usage(10_000_000, 1)] {
        assert!(matches!(
            store.settle_suggestion_call(&sent, bad),
            Err(Error::Invalid(_))
        ));
    }
    assert_eq!(view(&store, &lease).job_charged_tokens, 100);
    f.db()
        .execute(
            "UPDATE llm_jobs SET charged=0 WHERE job_id=?1",
            [lease.id().as_str()],
        )
        .unwrap();
    assert!(matches!(
        JobStore::open(f.workspace.clone(), f.policy.clone(), f.clock.clone()),
        Err(Error::Corrupt)
    ));
}

#[test]
fn database_constraints_and_foreign_keys_reject_incomplete_receipts_and_wrong_tenant() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    let r = store
        .reserve_suggestion_call(&lease, policy(), request(0, 1, 100))
        .unwrap();
    let db = f.db();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    assert!(
        db.execute(
            "UPDATE llm_calls SET state='settled',sent_at=1 WHERE id=?1",
            [r.id()]
        )
        .is_err()
    );
    assert!(
        db.execute(
            "UPDATE llm_calls SET state='unknown',sent_at=1 WHERE id=?1",
            [r.id()]
        )
        .is_err()
    );
    assert!(
        db.execute(
            "UPDATE llm_calls SET tenant=?1 WHERE id=?2",
            params!["tenant-b", r.id()]
        )
        .is_err()
    );
    assert_eq!(view(&store, &lease).job_charged_tokens, 100);
}

#[test]
fn second_job_attempt_with_network_admission_has_uncertain_failure_without_replay() {
    let f = Fixture::new();
    let store = f.open();
    let first = f.lease(&store, "tenant-a");
    assert_eq!(
        store.fail(&first, FailureCode::WorkerLost).unwrap(),
        JobState::Queued
    );
    let second = store.claim().unwrap().unwrap();
    assert_eq!(second.attempt(), 2);
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&second, policy(), request(0, 1, 100))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        store.fail(&second, FailureCode::WorkerLost).unwrap(),
        JobState::Failed
    );
    assert_eq!(
        store
            .get(second.tenant(), second.id())
            .unwrap()
            .error_code
            .as_deref(),
        Some("LLM_EXECUTION_UNCERTAIN")
    );
    store.settle_suggestion_call(&sent, usage(2000, 0)).unwrap();
    assert_eq!(view(&store, &second).job_charged_tokens, 2000);
    assert!(view(&store, &second).preview_only);
    assert!(store.claim().unwrap().is_none());
}

#[test]
fn invalid_limits_and_request_bounds_never_create_cost_records() {
    let f = Fixture::new();
    let store = f.open();
    let lease = f.lease(&store, "tenant-a");
    for invalid in [
        SuggestionBudgetPolicy {
            daily_tokens: 0,
            ..policy()
        },
        SuggestionBudgetPolicy {
            daily_tokens: 1_000_000_000_001,
            ..policy()
        },
        SuggestionBudgetPolicy {
            max_job_tokens: 10_000_001,
            ..policy()
        },
        SuggestionBudgetPolicy {
            max_retained_calls_global: 0,
            ..policy()
        },
        SuggestionBudgetPolicy {
            max_retained_calls_global: 1,
            max_retained_calls_per_tenant: 2,
            ..policy()
        },
    ] {
        assert!(matches!(
            store.reserve_suggestion_call(&lease, invalid, request(0, 1, 100)),
            Err(Error::Invalid(_))
        ));
    }
    for invalid in [
        request(64, 1, 100),
        request(0, 0, 100),
        request(0, 1, 0),
        request(0, 1, 32769),
    ] {
        assert!(matches!(
            store.reserve_suggestion_call(&lease, policy(), invalid),
            Err(Error::Invalid(_))
        ));
    }
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM llm_calls", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}
