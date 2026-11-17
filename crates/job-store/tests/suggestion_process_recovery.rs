#![cfg(unix)]
//! Real process loss after durable admission; no Provider/network is needed.
use lomcp_job_store::*;
use lomcp_workspace::{Digest, TenantId, Workspace};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn json() -> CanonicalJson {
    CanonicalJson::parse("{}").unwrap()
}
fn enqueue(store: &JobStore) -> Lease {
    store
        .enqueue(Submission {
            tenant: tenant(),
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
fn request() -> SuggestionCallRequest {
    SuggestionCallRequest {
        execution_digest: Digest::of(b"execution"),
        request_digest: Digest::of(b"request"),
        batch: 0,
        attempt: 1,
        reserved_tokens: 100,
    }
}

#[test]
#[ignore = "subprocess helper; parent kills after a committed ledger handshake"]
fn suggestion_crash_helper() {
    let root = std::env::var_os("LOMCP_TEST_SUGGEST_ROOT").unwrap();
    let marker = std::env::var_os("LOMCP_TEST_SUGGEST_MARKER").unwrap();
    let mode = std::env::var("LOMCP_TEST_SUGGEST_MODE").unwrap();
    let workspace = Arc::new(Workspace::open(std::path::Path::new(&root)).unwrap());
    let store = JobStore::open(workspace, StorePolicy::default(), Arc::new(SystemClock)).unwrap();
    let lease = enqueue(&store);
    let reservation = store
        .reserve_suggestion_call(&lease, SuggestionBudgetPolicy::default(), request())
        .unwrap();
    if mode != "reserved" {
        let sent = store.mark_suggestion_sent(reservation).unwrap();
        if mode == "settled" {
            store
                .settle_suggestion_call(
                    &sent,
                    SuggestionUsage {
                        input_tokens: 20,
                        output_tokens: 10,
                    },
                )
                .unwrap();
        }
        if mode == "unknown" {
            store
                .mark_suggestion_unknown(&sent, SuggestionUnknownReason::Transport)
                .unwrap();
        }
    }
    std::fs::write(marker, lease.id().as_str()).unwrap();
    loop {
        std::thread::park_timeout(Duration::from_secs(1));
    }
}
struct KillGuard(Child);
impl Drop for KillGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn kill9_recovers_reserved_but_never_replays_sent_settled_or_unknown_calls() {
    for mode in ["reserved", "sent", "settled", "unknown"] {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().canonicalize().unwrap();
        let root = parent.join("workspace");
        let marker = parent.join("committed");
        let mut child = KillGuard(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "suggestion_crash_helper",
                    "--ignored",
                    "--nocapture",
                ])
                .env("LOMCP_TEST_SUGGEST_ROOT", &root)
                .env("LOMCP_TEST_SUGGEST_MARKER", &marker)
                .env("LOMCP_TEST_SUGGEST_MODE", mode)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let id = loop {
            if let Ok(text) = std::fs::read_to_string(&marker)
                && let Ok(id) = JobId::parse(text)
            {
                break id;
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "child exited before ledger commit"
            );
            assert!(Instant::now() < deadline, "ledger handshake timed out");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(matches!(
            Workspace::open(&root),
            Err(lomcp_workspace::Error::InUse)
        ));
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        drop(child);
        let workspace = Arc::new(Workspace::open(&root).unwrap());
        let store =
            JobStore::open(workspace, StorePolicy::default(), Arc::new(SystemClock)).unwrap();
        let v = store.suggestion_budget(&tenant(), &id).unwrap();
        assert_eq!(v.pending_calls, 0);
        if mode == "reserved" {
            assert_eq!(v.job_charged_tokens, 0);
            assert!(!v.network_seen);
            let retry = store.claim().unwrap().unwrap();
            assert_eq!(retry.id(), &id);
            assert_eq!(retry.attempt(), 2);
            assert!(
                store
                    .reserve_suggestion_call(&retry, SuggestionBudgetPolicy::default(), request())
                    .is_ok()
            );
        } else {
            assert_eq!(
                v.job_charged_tokens,
                if mode == "settled" { 30 } else { 100 }
            );
            assert!(v.network_seen);
            assert_eq!(v.unknown_calls, if mode == "settled" { 0 } else { 1 });
            let job = store.get(&tenant(), &id).unwrap();
            assert_eq!(job.state, JobState::Failed);
            assert_eq!(job.error_code.as_deref(), Some("LLM_EXECUTION_UNCERTAIN"));
            assert!(store.claim().unwrap().is_none());
        }
    }
}

#[test]
fn old_process_handle_cannot_settle_after_workspace_reopens_with_new_owner() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("workspace");
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = JobStore::open(
        workspace.clone(),
        StorePolicy::default(),
        Arc::new(SystemClock),
    )
    .unwrap();
    let lease = enqueue(&store);
    let sent = store
        .mark_suggestion_sent(
            store
                .reserve_suggestion_call(&lease, SuggestionBudgetPolicy::default(), request())
                .unwrap(),
        )
        .unwrap();
    drop(store);
    drop(workspace);
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = JobStore::open(workspace, StorePolicy::default(), Arc::new(SystemClock)).unwrap();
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
    assert_eq!(
        store
            .suggestion_budget(&tenant(), lease.id())
            .unwrap()
            .job_charged_tokens,
        100
    );
}
