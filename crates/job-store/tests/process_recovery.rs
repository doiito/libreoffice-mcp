#![cfg(unix)]
//! Real process/SQLite crash tests. This is store recovery evidence, not a
//! substitute for the native document worker or MCP end-to-end tests.
use lomcp_job_store::*;
use lomcp_workspace::{Digest, TenantId, Workspace};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn json(s: &str) -> CanonicalJson {
    CanonicalJson::parse(s).unwrap()
}

#[test]
#[ignore = "subprocess helper; parent tests kill it after the durable claim handshake"]
fn crash_helper() {
    let root = std::env::var_os("LOMCP_TEST_ROOT").expect("only run through parent test");
    let marker = std::env::var_os("LOMCP_TEST_MARKER").unwrap();
    let workspace = Arc::new(Workspace::open(Path::new(&root)).unwrap());
    let store = JobStore::open(workspace, StorePolicy::default(), Arc::new(SystemClock)).unwrap();
    if std::env::var_os("LOMCP_TEST_RESUME").is_none() {
        store
            .enqueue(Submission {
                tenant: tenant(),
                operation: Operation::Fill,
                input_digest: Digest::of(b"input"),
                engine_revision: Digest::of(b"engine"),
                context: json("{}"),
                body: json("{}"),
                idempotency_key: None,
                reserve_bytes: 1024,
                timeout_ms: 300000,
            })
            .unwrap();
    }
    let lease = store.claim().unwrap().unwrap();
    // Both the job and its attempt have committed before the handshake.
    std::fs::write(
        marker,
        format!("{} {}", lease.id().as_str(), lease.attempt()),
    )
    .unwrap();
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

fn spawn_claim(root: &Path, marker: &Path, resume: bool) -> (KillGuard, JobId, u32) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "crash_helper", "--ignored", "--nocapture"])
        .env("LOMCP_TEST_ROOT", root)
        .env("LOMCP_TEST_MARKER", marker)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if resume {
        command.env("LOMCP_TEST_RESUME", "1");
    }
    let mut child = KillGuard(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    let handshake = loop {
        if let Ok(text) = std::fs::read_to_string(marker) {
            let mut fields = text.split_whitespace();
            if let (Some(id), Some(attempt)) = (fields.next(), fields.next()) {
                break (JobId::parse(id).unwrap(), attempt.parse().unwrap());
            }
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "claim process exited before committing handshake"
        );
        assert!(
            Instant::now() < deadline,
            "claim process did not commit within deadline"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(matches!(
        Workspace::open(root),
        Err(lomcp_workspace::Error::InUse)
    ));
    (child, handshake.0, handshake.1)
}
fn paths() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    (temp, parent.join("workspace"), parent.join("claimed"))
}

#[test]
fn kill9_releases_lock_and_restart_recovers_an_unexpired_lease() {
    let (_temp, root, marker) = paths();
    let (mut child, id, attempt) = spawn_claim(&root, &marker, false);
    assert_eq!(attempt, 1);
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    drop(child);
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = JobStore::open(workspace, StorePolicy::default(), Arc::new(SystemClock)).unwrap();
    assert_eq!(store.get(&tenant(), &id).unwrap().state, JobState::Queued);
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.attempt(), 2);
    assert_eq!(lease.id(), &id);
    store
        .succeed(&lease, &json(r#"{"recovered":true}"#), None)
        .unwrap();
    assert_eq!(
        store.get(&tenant(), &id).unwrap().state,
        JobState::Succeeded
    );
}

#[test]
fn repeated_process_crashes_cannot_create_a_third_attempt() {
    let (_temp, root, marker) = paths();
    let (first, id, attempt) = spawn_claim(&root, &marker, false);
    assert_eq!(attempt, 1);
    drop(first);
    std::fs::remove_file(&marker).unwrap();
    let (second, second_id, attempt) = spawn_claim(&root, &marker, true);
    assert_eq!(second_id, id);
    assert_eq!(attempt, 2);
    drop(second);
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = JobStore::open(workspace, StorePolicy::default(), Arc::new(SystemClock)).unwrap();
    assert_eq!(store.get(&tenant(), &id).unwrap().state, JobState::Failed);
    assert_eq!(
        store.get(&tenant(), &id).unwrap().error_code.as_deref(),
        Some("WORKER_LOST")
    );
    assert!(store.claim().unwrap().is_none());
    let events = store.audit_page(&tenant(), &id, 0, 100).unwrap();
    assert_eq!(
        events.iter().filter(|v| v.event == "retry_queued").count(),
        1
    );
}
