use super::*;
#[path = "../../../lomcp-suggest/tests/common/mod.rs"]
mod common;
use common::*;
use lomcp_job_store::{CanonicalJson, Clock, JobState, Operation, StorePolicy, Submission};
use lomcp_suggest::{
    provider::{CompletionFuture, HttpProvider, ObservationFuture, Protocol},
    receipt::ReceiptSource,
};
use lomcp_workspace::{TenantId, Workspace};
use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering},
    },
};
use tokio::sync::Notify;

#[path = "../../tests/support/private_receipt_bridge.rs"]
mod private_receipt_bridge;

struct Fixture {
    _temp: tempfile::TempDir,
    workspace: Arc<Workspace>,
    store: Arc<JobStore>,
    io: Arc<IoExecutor>,
    slots: Arc<Semaphore>,
    shutdown: Shutdown,
    clock: Arc<TestClock>,
}
struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}
impl Fixture {
    fn new() -> Self {
        Self::with_lease(30_000)
    }
    fn with_lease(lease_ms: i64) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("workspace");
        let workspace = Arc::new(Workspace::open(&root).unwrap());
        let clock = Arc::new(TestClock(AtomicI64::new(20_000 * 86_400_000 + 10_000)));
        let store = Arc::new(
            JobStore::open(
                workspace.clone(),
                StorePolicy {
                    lease_ms,
                    ..Default::default()
                },
                clock.clone(),
            )
            .unwrap(),
        );
        let io = Arc::new(IoExecutor::new(store.clone()).unwrap());
        Self {
            _temp: temp,
            workspace,
            store,
            io,
            slots: Arc::new(Semaphore::new(1)),
            shutdown: Shutdown::default(),
            clock,
        }
    }
    fn request(&self, provider: Arc<dyn Provider>) -> SuggestionExecution {
        self.store
            .enqueue(Submission {
                tenant: TenantId::parse("tenant-a").unwrap(),
                operation: Operation::Fill,
                input_digest: Digest::of(b"template"),
                engine_revision: Digest::of(b"engine"),
                context: CanonicalJson::parse("{}").unwrap(),
                body: CanonicalJson::parse("{}").unwrap(),
                idempotency_key: None,
                reserve_bytes: 1024,
                timeout_ms: 300000,
            })
            .unwrap();
        SuggestionExecution {
            lease: self.store.claim().unwrap().unwrap(),
            plan: Arc::new(plan("project: EAST;")),
            policy: Arc::new(Policy::new(&[], false).unwrap()),
            provider,
            budget: SuggestionBudgetPolicy::default(),
            audit: Default::default(),
            cancel: Cancellation::default(),
            timeout: Duration::from_secs(2),
        }
    }
    async fn execute(&self, request: SuggestionExecution) -> Result<SuggestionPreview, Error> {
        execute(
            self.io.clone(),
            self.store.clone(),
            self.slots.clone(),
            self.shutdown.clone(),
            request,
        )
        .await
    }
    async fn finish(&self) {
        self.io.seal();
        self.io.finish().await.unwrap();
        assert_eq!(self.io.snapshot().unwrap().in_flight, 0);
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.workspace.database_path()).unwrap()
    }
}
fn provider(server: &Server, protocol: Protocol) -> Arc<dyn Provider> {
    Arc::new(
        HttpProvider::new(config(server.endpoint.clone(), protocol), |_| {
            Some("synthetic-test-secret".into())
        })
        .unwrap(),
    )
}
async fn received(server: &Server) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if server.requests.try_recv().is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}
fn hang() -> Reply {
    Reply {
        hang: true,
        ..Reply::json(serde_json::json!({}))
    }
}

#[tokio::test]
async fn real_protocols_settle_single_authoritative_account_and_bind_identity() {
    for protocol in [Protocol::OpenAiChat, Protocol::AnthropicMessages] {
        let f = Fixture::new();
        let reply = Reply::json(envelope(protocol));
        let raw = reply.body.clone();
        let server = Server::start(vec![reply]);
        let request = f.request(provider(&server, protocol));
        let lease = request.lease.clone();
        let result = f.execute(request).await.unwrap();
        assert_eq!(result.budget.unwrap().job_charged_tokens, 120);
        assert_eq!(result.output.attempts.len(), 1);
        assert!(result.output.suggestions[0].automatic_eligible);
        assert_eq!(
            f.db()
                .query_row(
                    "SELECT state,input_tokens,output_tokens FROM llm_calls",
                    [],
                    |r| Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?
                    ))
                )
                .unwrap(),
            ("settled".into(), 100, 20)
        );
        let call = private_receipt_bridge::single_call_id(&f.db());
        let audit = f
            .store
            .private_suggestion_audit(lease.tenant(), lease.id(), &call)
            .unwrap();
        assert_eq!(audit.receipt.raw_for_audit(), Some(raw.as_slice()));
        assert!(audit.receipt.decoded_for_audit().is_some());
        assert_eq!(audit.receipt.metadata().outcome, AuditOutcome::Success);
        let evaluation: serde_json::Value =
            serde_json::from_slice(audit.evaluation.unwrap().json_for_audit()).unwrap();
        assert_eq!(evaluation["suggestions"][0]["tag"], "project");
        assert_eq!(server.requests.try_iter().count(), 1);
        assert_eq!(
            f.store.get(lease.tenant(), lease.id()).unwrap().state,
            JobState::Running
        );
        f.store
            .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None)
            .unwrap();
        f.finish().await;
    }
}

#[tokio::test]
async fn concurrent_identical_jobs_make_one_paid_request_and_waiter_uses_verified_cache() {
    let f = Fixture::new();
    f.slots.add_permits(1);
    let mut reply = Reply::json(envelope(Protocol::OpenAiChat));
    reply.delay = Duration::from_millis(200);
    let server = Server::start(vec![reply]);
    let first = f.request(provider(&server, Protocol::OpenAiChat));
    let second = f.request(provider(&server, Protocol::OpenAiChat));
    let (a, b) = tokio::join!(f.execute(first), f.execute(second));
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a.output.cache_hits + b.output.cache_hits, 1);
    assert!(a.output.cache_waits + b.output.cache_waits > 0);
    assert_eq!(a.output.suggestions.len(), 1);
    assert_eq!(b.output.suggestions.len(), 1);
    assert_eq!(server.requests.try_iter().count(), 1);
    assert_eq!(private_receipt_bridge::call_count(&f.db()), 1);
    assert_eq!(private_receipt_bridge::cache_count(&f.db()), 1);
    assert_eq!(private_receipt_bridge::cache_ref_count(&f.db()), 1);
    f.finish().await;
}

#[tokio::test]
async fn cache_hit_ignores_old_adoption_record_and_recomputes_current_policy_without_http() {
    let f = Fixture::new();
    let server = Server::start(vec![Reply::json(envelope(Protocol::OpenAiChat))]);
    let first = f.request(provider(&server, Protocol::OpenAiChat));
    let first = f.execute(first).await.unwrap();
    assert_eq!(first.output.cache_hits, 0);
    assert_eq!(server.requests.try_iter().count(), 1);
    private_receipt_bridge::corrupt_old_network_evaluation(&f.db());
    let second = f.request(provider(&server, Protocol::OpenAiChat));
    let second = f.execute(second).await.unwrap();
    assert_eq!(second.output.cache_hits, 1);
    assert!(second.output.attempts.is_empty());
    assert!(second.output.suggestions[0].automatic_eligible);
    assert!(server.requests.try_recv().is_err());
    assert_eq!(private_receipt_bridge::call_count(&f.db()), 1);
    assert_eq!(private_receipt_bridge::cache_ref_count(&f.db()), 1);
    f.finish().await;
}

#[tokio::test]
async fn cancelling_a_cache_waiter_creates_no_call_fee_or_second_http_request() {
    let f = Fixture::new();
    f.slots.add_permits(1);
    let mut reply = Reply::json(envelope(Protocol::OpenAiChat));
    reply.delay = Duration::from_millis(300);
    let server = Server::start(vec![reply]);
    let first = f.request(provider(&server, Protocol::OpenAiChat));
    let second = f.request(provider(&server, Protocol::OpenAiChat));
    let cancel = second.cancel.clone();
    let first_task = tokio::spawn(execute(
        f.io.clone(),
        f.store.clone(),
        f.slots.clone(),
        f.shutdown.clone(),
        first,
    ));
    received(&server).await;
    let second_lease = second.lease.clone();
    let second_task = tokio::spawn(execute(
        f.io.clone(),
        f.store.clone(),
        f.slots.clone(),
        f.shutdown.clone(),
        second,
    ));
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if f.io.snapshot().is_some_and(|snapshot| {
                snapshot.activity.executing.get("suggestion_execution") == Some(&2)
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let second = second_task.await.unwrap().unwrap();
    assert!(second.output.cancelled);
    assert!(second.output.attempts.is_empty());
    assert!(second.output.cache_waits > 0);
    assert!(second.budget.is_none());
    let first = first_task.await.unwrap().unwrap();
    assert_eq!(first.output.attempts.len(), 1);
    assert_eq!(private_receipt_bridge::call_count(&f.db()), 1);
    assert_eq!(
        private_receipt_bridge::call_count_for_job(&f.db(), second_lease.id()),
        0
    );
    assert!(server.requests.try_recv().is_err());
    f.finish().await;
}

#[tokio::test]
async fn production_receipt_save_failure_keeps_fee_and_never_replays_http_or_returns_candidates() {
    let f = Fixture::new();
    let server = Server::start(vec![Reply::json(envelope(Protocol::OpenAiChat))]);
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let lease = request.lease.clone();
    private_receipt_bridge::inject_receipt_save_failure(&f.db());
    assert!(matches!(
        f.execute(request).await,
        Err(Error::Suggestion(lomcp_suggest::Error::Accounting))
    ));
    assert_eq!(server.requests.try_iter().count(), 1);
    let budget = f
        .store
        .suggestion_budget(lease.tenant(), lease.id())
        .unwrap();
    assert_eq!(budget.job_charged_tokens, 120);
    assert_eq!(private_receipt_bridge::call_state(&f.db()), "settled");
    assert_eq!(private_receipt_bridge::private_check_count(&f.db()), 0);
    assert_eq!(
        private_receipt_bridge::private_blob_state(&f.db()),
        "reserved"
    );
    let call = private_receipt_bridge::single_call_id(&f.db());
    assert!(matches!(
        f.store
            .private_suggestion_audit(lease.tenant(), lease.id(), &call),
        Err(lomcp_job_store::Error::SuggestionPending)
    ));
    f.finish().await;
}

#[tokio::test]
async fn sent_is_durable_before_http_and_cancelled_http_keeps_full_charge() {
    let f = Fixture::new();
    let server = Server::start(vec![hang()]);
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let cancel = request.cancel.clone();
    let lease = request.lease.clone();
    let reserved = request.plan.batches[0].reservation_tokens();
    let work = f.execute(request);
    tokio::pin!(work);
    tokio::select! {result=&mut work=>panic!("completed before HTTP observation: {}",result.is_ok()),_=received(&server)=>()}
    assert_eq!(
        f.db()
            .query_row("SELECT state FROM llm_calls", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "sent"
    );
    cancel.cancel();
    let output = work.await.unwrap();
    assert!(output.output.cancelled);
    assert_eq!(output.budget.unwrap().job_charged_tokens, reserved);
    assert_eq!(
        f.store.get(lease.tenant(), lease.id()).unwrap().state,
        JobState::Cancelled
    );
    let call = private_receipt_bridge::single_call_id(&f.db());
    let audit = f
        .store
        .private_suggestion_audit(lease.tenant(), lease.id(), &call)
        .unwrap();
    assert_eq!(audit.receipt.metadata().outcome, AuditOutcome::Cancelled);
    assert_eq!(
        audit.receipt.metadata().missing_reason,
        Some(AuditMissingReason::Interrupted)
    );
    assert!(audit.receipt.raw_for_audit().is_none());
    f.finish().await;
}

#[tokio::test]
async fn http_unknown_retry_cost_is_shared_with_tenant_daily_quota() {
    let f = Fixture::new();
    let mut unavailable = Reply::json(serde_json::json!({}));
    unavailable.status = 503;
    let server = Server::start(vec![
        unavailable,
        Reply::json(envelope(Protocol::OpenAiChat)),
    ]);
    let mut request = f.request(provider(&server, Protocol::OpenAiChat));
    let reserve = request.plan.batches[0].reservation_tokens();
    request.budget.daily_tokens = reserve * 2;
    let out = f.execute(request).await.unwrap();
    assert_eq!(out.output.attempts.len(), 2);
    assert_eq!(out.budget.unwrap().job_charged_tokens, reserve + 120);
    let server2 = Server::start(vec![hang()]);
    let mut denied = f.request(provider(&server2, Protocol::OpenAiChat));
    denied.budget.daily_tokens = reserve * 2;
    let out = f.execute(denied).await.unwrap();
    assert!(out.output.force_preview_only);
    assert!(out.output.attempts.is_empty());
    assert!(server2.requests.try_recv().is_err());
    f.finish().await;
}

#[tokio::test]
async fn valid_refusal_invalid_model_and_overage_all_settle_without_retry() {
    for kind in ["refusal", "invalid", "overage"] {
        let f = Fixture::new();
        let mut body = envelope(Protocol::OpenAiChat);
        match kind {
            "refusal" => body["choices"][0]["finish_reason"] = serde_json::json!("content_filter"),
            "invalid" => body["choices"][0]["message"]["content"] = serde_json::json!("{bad}"),
            _ => {
                body["usage"] = serde_json::json!({"prompt_tokens":100000,"completion_tokens":20,"total_tokens":100020})
            }
        }
        let server = Server::start(vec![Reply::json(body)]);
        let request = f.request(provider(&server, Protocol::OpenAiChat));
        let out = f.execute(request).await.unwrap();
        assert!(out.output.suggestions.is_empty());
        assert_eq!(out.output.attempts.len(), 1);
        assert_eq!(
            out.budget.unwrap().job_charged_tokens,
            if kind == "overage" { 100020 } else { 120 }
        );
        assert_eq!(out.output.force_preview_only, kind == "overage");
        f.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_aborts_network_and_retains_unknown_charge() {
    let f = Fixture::new();
    let server = Server::start(vec![hang()]);
    let mut request = f.request(provider(&server, Protocol::OpenAiChat));
    request.timeout = Duration::from_millis(150);
    let lease = request.lease.clone();
    let reserved = request.plan.batches[0].reservation_tokens();
    // The total deadline includes SQLite admission. Establish the premise of
    // this AFTER-send test without extending the production 150ms timeout.
    // A runnable yield keeps paused Tokio time from auto-advancing while real
    // SQLite/network IO drains; the separate admission test covers before-send.
    let logical_start = tokio::time::Instant::now();
    let work = f.execute(request);
    tokio::pin!(work);
    let waiting = std::time::Instant::now();
    loop {
        tokio::select! {biased;
            result = &mut work => panic!("execution ended before observed HTTP: {}", result.is_ok()),
            _ = tokio::task::yield_now() => {
                if server.requests.try_recv().is_ok() { break; }
                assert!(waiting.elapsed() < Duration::from_secs(3), "HTTP handshake was not observed");
            }
        }
    }
    assert_eq!(logical_start.elapsed(), Duration::ZERO);
    tokio::time::advance(Duration::from_millis(150)).await;
    let draining = std::time::Instant::now();
    let out = loop {
        tokio::select! {biased;
            result = &mut work => break result.unwrap(),
            _ = tokio::task::yield_now() => {
                assert!(draining.elapsed() < Duration::from_secs(3), "timeout accounting did not drain");
            }
        }
    };
    assert_eq!(logical_start.elapsed(), Duration::from_millis(150));
    tokio::time::resume();
    assert!(out.output.timed_out);
    assert_eq!(out.budget.unwrap().job_charged_tokens, reserved);
    assert_eq!(
        f.store.get(lease.tenant(), lease.id()).unwrap().state,
        JobState::Cancelled
    );
    let call = private_receipt_bridge::single_call_id(&f.db());
    let audit = f
        .store
        .private_suggestion_audit(lease.tenant(), lease.id(), &call)
        .unwrap();
    assert_eq!(audit.receipt.metadata().outcome, AuditOutcome::Timeout);
    assert_eq!(
        audit.receipt.metadata().missing_reason,
        Some(AuditMissingReason::Interrupted)
    );
    f.finish().await;
}

#[tokio::test]
async fn outer_future_abort_keeps_owned_cleanup_registered_until_drain() {
    let f = Fixture::new();
    let server = Server::start(vec![hang()]);
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let lease = request.lease.clone();
    let io = f.io.clone();
    let store = f.store.clone();
    let slots = f.slots.clone();
    let shutdown = f.shutdown.clone();
    let caller = tokio::spawn(execute(io, store, slots, shutdown, request));
    received(&server).await;
    caller.abort();
    match caller.await {
        Err(error) => assert!(error.is_cancelled()),
        Ok(_) => panic!("caller was not aborted"),
    }
    f.io.seal();
    tokio::time::timeout(Duration::from_secs(3), f.io.finish())
        .await
        .unwrap()
        .unwrap();
    let budget = f
        .store
        .suggestion_budget(lease.tenant(), lease.id())
        .unwrap();
    assert_eq!(budget.pending_calls, 0);
    assert_eq!(budget.unknown_calls, 1);
    assert_eq!(
        f.store.get(lease.tenant(), lease.id()).unwrap().state,
        JobState::Cancelled
    );
    assert_eq!(f.slots.available_permits(), 1);
}

struct LockAfterReceipt {
    inner: HttpProvider,
    path: PathBuf,
    locked: Notify,
    holder: Mutex<Option<rusqlite::Connection>>,
}
impl LockAfterReceipt {
    fn lock_store(&self) {
        let db = rusqlite::Connection::open(&self.path).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        *self.holder.lock().unwrap() = Some(db);
        self.locked.notify_one();
    }
}
impl Provider for LockAfterReceipt {
    fn complete<'a>(&'a self, request: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async move {
            let result = self.inner.complete(request).await?;
            self.lock_store();
            Ok(result)
        })
    }
    fn receipt_source(&self) -> ReceiptSource {
        self.inner.receipt_source()
    }
    fn complete_observed<'a>(&'a self, request: &'a CompletionRequest) -> ObservationFuture<'a> {
        Box::pin(async move {
            let observation = self.inner.complete_observed(request).await;
            if observation.result.is_ok() {
                self.lock_store();
            }
            observation
        })
    }
    fn protocol_name(&self) -> &'static str {
        self.inner.protocol_name()
    }
    fn identity_digest(&self) -> Option<String> {
        self.inner.identity_digest()
    }
}
#[tokio::test]
async fn known_receipt_survives_cancel_and_outer_abort_while_sqlite_is_slow() {
    let f = Fixture::new();
    let server = Server::start(vec![Reply::json(envelope(Protocol::OpenAiChat))]);
    let provider = Arc::new(LockAfterReceipt {
        inner: HttpProvider::new(
            config(server.endpoint.clone(), Protocol::OpenAiChat),
            |_| Some("test".into()),
        )
        .unwrap(),
        path: f.workspace.database_path().to_owned(),
        locked: Notify::new(),
        holder: Mutex::new(None),
    });
    let request = f.request(provider.clone());
    let lease = request.lease.clone();
    let cancel = request.cancel.clone();
    let caller = tokio::spawn(execute(
        f.io.clone(),
        f.store.clone(),
        f.slots.clone(),
        f.shutdown.clone(),
        request,
    ));
    tokio::time::timeout(Duration::from_secs(3), provider.locked.notified())
        .await
        .unwrap();
    // This timer runs on the same single-thread Tokio runtime while the real
    // SQLite settlement is blocked on another thread.
    tokio::time::sleep(Duration::from_millis(50)).await;
    cancel.cancel();
    caller.abort();
    let _ = caller.await;
    provider
        .holder
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .execute_batch("COMMIT")
        .unwrap();
    f.io.seal();
    tokio::time::timeout(Duration::from_secs(3), f.io.finish())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        f.store
            .suggestion_budget(lease.tenant(), lease.id())
            .unwrap()
            .job_charged_tokens,
        120
    );
    assert_eq!(
        f.db()
            .query_row("SELECT state FROM llm_calls", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "settled"
    );
    assert_eq!(
        f.store.get(lease.tenant(), lease.id()).unwrap().state,
        JobState::Cancelled
    );
}

#[tokio::test]
async fn lease_renewal_runs_during_http_and_external_cancel_prevents_result() {
    let f = Fixture::with_lease(150);
    let server = Server::start(vec![hang()]);
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let lease = request.lease.clone();
    let work = f.execute(request);
    tokio::pin!(work);
    let initial = f
        .db()
        .query_row("SELECT lease_until FROM jobs", [], |r| r.get::<_, i64>(0))
        .unwrap();
    tokio::select! {result=&mut work=>panic!("unexpected early result {}",result.is_ok()),_=received(&server)=>()}
    f.clock.0.fetch_add(100, Ordering::SeqCst);
    tokio::select! {result=&mut work=>panic!("unexpected early result {}",result.is_ok()),wait=tokio::time::timeout(Duration::from_secs(3),async {
        loop {if f.db().query_row("SELECT lease_until FROM jobs",[],|r|r.get::<_,i64>(0)).unwrap()>initial {break;}tokio::time::sleep(Duration::from_millis(5)).await;}
    })=>wait.unwrap()}
    f.store.cancel(lease.tenant(), lease.id()).unwrap();
    assert!(work.await.is_err());
    f.finish().await;
}

#[tokio::test]
async fn expired_lease_stops_network_and_cannot_publish_a_late_result() {
    let f = Fixture::with_lease(150);
    let server = Server::start(vec![hang()]);
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let lease = request.lease.clone();
    let work = f.execute(request);
    tokio::pin!(work);
    tokio::select! {result=&mut work=>panic!("unexpected result {}",result.is_ok()),_=received(&server)=>()}
    f.clock.0.fetch_add(151, Ordering::SeqCst);
    assert!(work.await.is_err());
    f.finish().await;
    let budget = f
        .store
        .suggestion_budget(lease.tenant(), lease.id())
        .unwrap();
    assert_eq!(budget.unknown_calls, 1);
    assert!(matches!(
        f.store
            .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None),
        Err(lomcp_job_store::Error::StaleLease)
    ));
}

#[tokio::test]
async fn execution_identity_drift_cannot_reuse_a_lease_for_more_network_calls() {
    let f = Fixture::new();
    let server = Server::start(vec![Reply::json(envelope(Protocol::OpenAiChat))]);
    let original = f.request(provider(&server, Protocol::OpenAiChat));
    let lease = original.lease.clone();
    f.execute(original).await.unwrap();
    let next = Server::start(vec![hang()]);
    let changed = SuggestionExecution {
        lease: lease.clone(),
        plan: Arc::new(plan("project: WEST;")),
        policy: Arc::new(Policy::new(&[], false).unwrap()),
        provider: provider(&next, Protocol::OpenAiChat),
        budget: SuggestionBudgetPolicy::default(),
        audit: Default::default(),
        cancel: Cancellation::default(),
        timeout: Duration::from_secs(2),
    };
    assert!(matches!(
        f.execute(changed).await,
        Err(Error::Suggestion(lomcp_suggest::Error::Accounting))
    ));
    assert!(next.requests.try_recv().is_err());
    assert_eq!(
        f.store
            .suggestion_budget(lease.tenant(), lease.id())
            .unwrap()
            .job_charged_tokens,
        120
    );
    f.finish().await;
}

#[tokio::test]
async fn real_http_retry_limit_creates_three_distinct_unknown_reservations() {
    let f = Fixture::new();
    let server = Server::start(
        (0..3)
            .map(|_| {
                let mut reply = Reply::json(serde_json::json!({}));
                reply.status = 503;
                reply
            })
            .collect(),
    );
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let lease = request.lease.clone();
    let reserved = request.plan.batches[0].reservation_tokens();
    let out = f.execute(request).await.unwrap();
    assert_eq!(out.output.attempts.len(), 3);
    let budget = out.budget.unwrap();
    assert_eq!(budget.unknown_calls, 3);
    assert_eq!(budget.job_charged_tokens, 3 * reserved);
    assert_eq!(f.db().query_row("SELECT group_concat(attempt,',') FROM (SELECT attempt FROM llm_calls ORDER BY attempt)",[],|r|r.get::<_,String>(0)).unwrap(),"1,2,3");
    let calls = private_receipt_bridge::call_ids(&f.db());
    for call in calls {
        let audit = f
            .store
            .private_suggestion_audit(lease.tenant(), lease.id(), &call)
            .unwrap();
        assert_eq!(audit.receipt.metadata().outcome, AuditOutcome::Unavailable);
        assert_eq!(
            audit.receipt.metadata().missing_reason,
            Some(AuditMissingReason::HttpStatus)
        );
    }
    assert_eq!(server.requests.try_iter().count(), 3);
    f.finish().await;
}

#[tokio::test]
async fn shutdown_cancels_http_and_drains_all_suggestion_ownership() {
    let f = Fixture::new();
    let server = Server::start(vec![hang()]);
    let request = f.request(provider(&server, Protocol::OpenAiChat));
    let work = f.execute(request);
    tokio::pin!(work);
    tokio::select! {result=&mut work=>panic!("unexpected early result {}",result.is_ok()),_=received(&server)=>()}
    f.io.seal();
    f.shutdown.cancel();
    assert!(work.await.unwrap().output.cancelled);
    f.io.finish().await.unwrap();
    assert_eq!(f.io.snapshot().unwrap().pending_cancellations, 0);
    assert_eq!(f.io.snapshot().unwrap().in_flight, 0);
}

struct Unregistered;
impl Provider for Unregistered {
    fn complete<'a>(&'a self, _: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async { panic!("unregistered Provider must not run") })
    }
    fn protocol_name(&self) -> &'static str {
        "unregistered"
    }
}
struct RegisteredUnobserved;
impl Provider for RegisteredUnobserved {
    fn complete<'a>(&'a self, _: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async { panic!("unobserved Provider must be rejected before execution") })
    }
    fn protocol_name(&self) -> &'static str {
        "registered-unobserved"
    }
    fn identity_digest(&self) -> Option<String> {
        Some(Digest::of(b"registered-unobserved").as_str().into())
    }
}
#[tokio::test]
async fn unknown_provider_identity_and_exhausted_execution_slots_never_call_http() {
    let f = Fixture::new();
    assert!(matches!(
        f.execute(f.request(Arc::new(Unregistered))).await,
        Err(Error::InvalidInput)
    ));
    assert!(matches!(
        f.execute(f.request(Arc::new(RegisteredUnobserved))).await,
        Err(Error::Suggestion(lomcp_suggest::Error::InvalidInput))
    ));
    assert_eq!(private_receipt_bridge::call_count(&f.db()), 0);
    let permit = f.slots.clone().acquire_owned().await.unwrap();
    let server = Server::start(vec![hang()]);
    assert!(matches!(
        f.execute(f.request(provider(&server, Protocol::OpenAiChat)))
            .await,
        Err(Error::Capacity)
    ));
    assert!(server.requests.try_recv().is_err());
    drop(permit);
    f.finish().await;
}

struct Panics;
impl Provider for Panics {
    fn complete<'a>(&'a self, _: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async { panic!("synthetic provider panic") })
    }
    fn protocol_name(&self) -> &'static str {
        "panic-fixture"
    }
    fn receipt_source(&self) -> ReceiptSource {
        ReceiptSource::HttpJson
    }
    fn complete_observed<'a>(&'a self, _: &'a CompletionRequest) -> ObservationFuture<'a> {
        Box::pin(async { panic!("synthetic observed provider panic") })
    }
    fn identity_digest(&self) -> Option<String> {
        Some(Digest::of(b"panic-fixture").as_str().into())
    }
}
#[tokio::test]
async fn provider_task_panic_cancels_job_and_shutdown_does_not_hide_failure() {
    let f = Fixture::new();
    let request = f.request(Arc::new(Panics));
    let lease = request.lease.clone();
    assert!(matches!(
        f.execute(request).await,
        Err(Error::WorkerCrashed)
    ));
    f.io.seal();
    assert!(f.io.finish().await.is_err());
    assert_eq!(
        f.store.get(lease.tenant(), lease.id()).unwrap().state,
        JobState::Cancelled
    );
    assert!(f.io.snapshot().unwrap().operation_failures > 0);
}

#[test]
fn identities_change_with_plan_provider_and_policy_but_never_hash_key_contents() {
    let cfg = config("http://127.0.0.1:1/completion".into(), Protocol::OpenAiChat);
    let a = HttpProvider::new(cfg.clone(), |_| Some("key-a".into())).unwrap();
    let b = HttpProvider::new(cfg.clone(), |_| Some("key-b".into())).unwrap();
    assert_eq!(a.identity_digest(), b.identity_digest());
    let mut other = cfg;
    other.model = "different".into();
    let c = HttpProvider::new(other, |_| Some("key-a".into())).unwrap();
    assert_ne!(a.identity_digest(), c.identity_digest());
    assert_ne!(
        plan("project: EAST;").identity_digest(),
        plan("project: WEST;").identity_digest()
    );
    assert_ne!(
        Policy::new(&[], false).unwrap().identity_digest(),
        Policy::new(&["project".into()], false)
            .unwrap()
            .identity_digest()
    );
}

#[tokio::test]
async fn cancellation_or_deadline_during_sqlite_admission_never_starts_http() {
    for cancel_request in [false, true] {
        let f = Fixture::new();
        let server = Server::start(vec![hang()]);
        let mut request = f.request(provider(&server, Protocol::OpenAiChat));
        if !cancel_request {
            request.timeout = Duration::from_millis(50);
        }
        let cancel = request.cancel.clone();
        let hold = f.db();
        hold.execute_batch("BEGIN IMMEDIATE").unwrap();
        let caller = tokio::spawn(execute(
            f.io.clone(),
            f.store.clone(),
            f.slots.clone(),
            f.shutdown.clone(),
            request,
        ));
        tokio::time::sleep(Duration::from_millis(100)).await;
        if cancel_request {
            cancel.cancel();
        }
        hold.execute_batch("COMMIT").unwrap();
        let out = caller.await.unwrap().unwrap();
        assert_eq!(out.output.cancelled, cancel_request);
        assert_eq!(out.output.timed_out, !cancel_request);
        assert_eq!(out.budget.map_or(0, |b| b.job_charged_tokens), 0);
        assert!(server.requests.try_recv().is_err());
        f.finish().await;
    }
}

#[tokio::test]
async fn output_token_overage_within_total_reservation_is_persistently_preview_only() {
    let f = Fixture::new();
    let mut body = envelope(Protocol::OpenAiChat);
    body["usage"] =
        serde_json::json!({"prompt_tokens":100,"completion_tokens":2100,"total_tokens":2200});
    let server = Server::start(vec![
        Reply::json(body),
        Reply::json(envelope(Protocol::OpenAiChat)),
    ]);
    let mut request = f.request(provider(&server, Protocol::OpenAiChat));
    let project = plan("").selected_contexts[0].clone();
    let mut scope = project.clone();
    scope.tag = "scope".into();
    request.plan = Arc::new(
        Plan::prepare(
            &[project, scope],
            &lomcp_suggest::Input {
                opt_in: true,
                tag_whitelist: ["project".into(), "scope".into()].into(),
                hints: "project: EAST; scope: NORTH;".into(),
                ..Default::default()
            },
            lomcp_suggest::plan::Limits {
                batch_tags: 1,
                ..Default::default()
            },
            lomcp_suggest::plan::PromptAsset::load("1.0.0").unwrap(),
        )
        .unwrap(),
    );
    let lease = request.lease.clone();
    assert!(request.plan.batches[0].reservation_tokens() > 2200);
    let result = f.execute(request).await.unwrap();
    assert!(result.output.force_preview_only);
    assert_eq!(result.output.attempts.len(), 1);
    let budget = result.budget.unwrap();
    assert!(budget.preview_only);
    assert_eq!(budget.job_charged_tokens, 2200);
    let plan = f
        .workspace
        .tenant(lease.tenant())
        .unwrap()
        .plan_artifact(b"result", 1024)
        .unwrap();
    assert!(matches!(
        f.store.prepare_publication(&lease, &plan),
        Err(lomcp_job_store::Error::SuggestionBudget)
    ));
    f.finish().await;
}

struct InvalidFailureUsage(HttpProvider);
impl Provider for InvalidFailureUsage {
    fn complete<'a>(&'a self, request: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async move {
            self.0.complete(request).await?;
            Err(lomcp_suggest::provider::ProviderFailure {
                code: lomcp_suggest::provider::ProviderError::Unavailable,
                retry_after: None,
                stop_retry: false,
                observed_usage: Some(Usage {
                    input_tokens: u64::MAX,
                    output_tokens: 1,
                }),
            })
        })
    }
    fn protocol_name(&self) -> &'static str {
        self.0.protocol_name()
    }
    fn receipt_source(&self) -> ReceiptSource {
        self.0.receipt_source()
    }
    fn complete_observed<'a>(&'a self, request: &'a CompletionRequest) -> ObservationFuture<'a> {
        Box::pin(async move {
            let mut observation = self.0.complete_observed(request).await;
            if observation.result.is_ok() {
                observation.result = Err(lomcp_suggest::provider::ProviderFailure {
                    code: lomcp_suggest::provider::ProviderError::Unavailable,
                    retry_after: None,
                    stop_retry: false,
                    observed_usage: Some(Usage {
                        input_tokens: u64::MAX,
                        output_tokens: 1,
                    }),
                });
            }
            observation
        })
    }
    fn identity_digest(&self) -> Option<String> {
        self.0.identity_digest()
    }
}
#[tokio::test]
async fn malformed_usage_on_a_transient_failure_keeps_charge_and_must_not_retry() {
    let f = Fixture::new();
    let server = Server::start(
        (0..3)
            .map(|_| Reply::json(envelope(Protocol::OpenAiChat)))
            .collect(),
    );
    let provider = Arc::new(InvalidFailureUsage(
        HttpProvider::new(
            config(server.endpoint.clone(), Protocol::OpenAiChat),
            |_| Some("test".into()),
        )
        .unwrap(),
    ));
    let request = f.request(provider);
    let reserved = request.plan.batches[0].reservation_tokens();
    let out = f.execute(request).await.unwrap();
    assert_eq!(out.output.attempts.len(), 1);
    assert!(out.output.force_preview_only);
    let budget = out.budget.unwrap();
    assert_eq!(budget.job_charged_tokens, reserved);
    assert_eq!(budget.unknown_calls, 1);
    assert!(budget.preview_only);
    f.finish().await;
}
