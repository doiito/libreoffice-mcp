#![cfg(unix)]
use lomcp_workspace::{Digest, Error, TenantId, Workspace};
use std::os::unix::fs::{PermissionsExt, symlink};

#[test]
fn source_receipts_are_scoped_and_original_cas_is_never_overwritten() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = Workspace::open(&root.join("data")).unwrap();
    let tenant = TenantId::parse("tenant-a").unwrap();
    let files = workspace.tenant(&tenant).unwrap();
    let digest = files.put_cas(b"original", 100).unwrap();
    let source = files.stage_cas_source(b"original", 100).unwrap();
    assert!(workspace.owns_cas_source(&tenant, &source));
    assert_eq!(source.digest(), &digest);
    assert_eq!(source.size(), 8);
    assert_eq!(files.read_cas_source(&digest, 100).unwrap(), b"original");
    let other = Workspace::open(&root.join("other")).unwrap();
    assert!(!other.owns_cas_source(&tenant, &source));
    assert!(!workspace.owns_cas_source(&TenantId::parse("tenant-b").unwrap(), &source));
    let removed = files.remove_cas_source(&digest).unwrap();
    assert!(workspace.owns_cas_source_removal(&tenant, &removed));
    assert!(!other.owns_cas_source_removal(&tenant, &removed));
    assert_eq!(files.read_cas(&digest, 100).unwrap(), b"original");
    files.remove_cas_source(&digest).unwrap();
}
#[test]
fn partial_or_linked_sources_do_not_become_ready_receipts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("data");
    let workspace = Workspace::open(&root).unwrap();
    let tenant = TenantId::parse("tenant-a").unwrap();
    let files = workspace.tenant(&tenant).unwrap();
    let expected = Digest::of(b"complete");
    let path = root
        .join("tenants/tenant-a/imports")
        .join(expected.as_str());
    std::fs::write(&path, b"partial").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        files.stage_cas_source(b"complete", 100),
        Err(Error::Integrity)
    ));
    files.remove_cas_source(&expected).unwrap();
    let source = files.stage_cas_source(b"complete", 100).unwrap();
    assert_eq!(source.size(), 8);
    let linked = root.join("another-link");
    std::fs::hard_link(&path, &linked).unwrap();
    assert!(matches!(
        files.read_cas_source(&expected, 100),
        Err(Error::Permissions)
    ));
    files.remove_cas_source(&expected).unwrap();
    assert_eq!(std::fs::read(&linked).unwrap(), b"complete");
    symlink(&linked, &path).unwrap();
    assert!(files.read_cas_source(&expected, 100).is_err());
    files.remove_cas_source(&expected).unwrap();
    assert_eq!(std::fs::read(&linked).unwrap(), b"complete");
}

#[test]
fn import_gate_is_shared_by_all_connections_holding_the_workspace() {
    use std::sync::{Arc, Barrier, mpsc};
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let guard = workspace.lock_imports().unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let (send, receive) = mpsc::channel();
    let thread = {
        let workspace = workspace.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            let _other_connection_guard = workspace.lock_imports().unwrap();
            send.send(()).unwrap();
        })
    };
    barrier.wait();
    assert!(receive.try_recv().is_err());
    drop(guard);
    receive
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    thread.join().unwrap();
}

#[test]
fn import_gate_wait_respects_deadline_and_workspace_shutdown() {
    use lomcp_workspace::IoBudget;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let guard = workspace.lock_imports().unwrap();
    let other = workspace.clone();
    let thread = std::thread::spawn(move || {
        let started = Instant::now();
        assert!(
            other
                .lock_imports_with_budget(&IoBudget::new(Duration::from_millis(60)))
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_millis(500));
    });
    thread.join().unwrap();
    let other = workspace.clone();
    let thread = std::thread::spawn(move || {
        assert!(
            other
                .lock_imports_with_budget(&IoBudget::new(Duration::from_secs(10)))
                .is_err()
        );
    });
    let started = Instant::now();
    workspace.cancel_io();
    thread.join().unwrap();
    assert!(started.elapsed() < Duration::from_millis(500));
    drop(guard);
}
