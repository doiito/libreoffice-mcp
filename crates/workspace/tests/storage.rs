#![cfg(unix)]
use lomcp_workspace::{ArtifactId, Digest, Error, InboxName, TenantId, Workspace};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};

fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}
fn root(temp: &tempfile::TempDir) -> PathBuf {
    temp.path().canonicalize().unwrap().join("workspace")
}

#[test]
fn identifiers_and_deserialization_cannot_express_paths() {
    for invalid in [
        "", "../b", "a/../b", "a\\b", "a:b", "a b", "A", "租户", "a\0", "a\nb", "-a", "_a",
    ] {
        assert!(TenantId::parse(invalid).is_err(), "{invalid:?}");
        assert!(
            serde_json::from_str::<TenantId>(&serde_json::to_string(invalid).unwrap()).is_err()
        );
    }
    for valid in ["a", "0", "tenant-123_a"] {
        TenantId::parse(valid).unwrap();
    }
    assert!(TenantId::parse("a".repeat(65)).is_err());
    for invalid in [
        "../a",
        "/x",
        "a:b",
        "a\\b",
        "NUL.docx",
        "COM1.docx",
        "a.",
        "a ",
        "a\n",
        "",
    ] {
        assert!(InboxName::parse(invalid).is_err(), "{invalid:?}");
    }
    InboxName::parse("合同 模板.docx").unwrap();
    assert!(Digest::parse("a".repeat(63)).is_err());
    assert!(Digest::parse("A".repeat(64)).is_err());
    assert!(ArtifactId::parse("out_../x").is_err());
    assert!(Workspace::open(std::path::Path::new("relative")).is_err());
}

#[test]
fn root_lock_lives_until_last_owner_is_dropped() {
    let temp = tempfile::tempdir().unwrap();
    let path = root(&temp);
    let workspace = Arc::new(Workspace::open(&path).unwrap());
    let clone = workspace.clone();
    let tenant_workspace = workspace.tenant(&tenant()).unwrap();
    assert!(matches!(Workspace::open(&path), Err(Error::InUse)));
    drop(workspace);
    assert!(matches!(Workspace::open(&path), Err(Error::InUse)));
    drop(clone);
    assert!(matches!(Workspace::open(&path), Err(Error::InUse)));
    drop(tenant_workspace);
    Workspace::open(&path).unwrap();
}

#[test]
fn cas_deduplicates_concurrent_publication_and_rechecks_content() {
    let temp = tempfile::tempdir().unwrap();
    let path = root(&temp);
    let workspace = Arc::new(Workspace::open(&path).unwrap());
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let workspace = workspace.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let tenant = workspace.tenant(&tenant()).unwrap();
                barrier.wait();
                tenant.put_cas(b"same immutable template", 1024).unwrap()
            })
        })
        .collect();
    let digests: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(
        digests
            .iter()
            .all(|d| d == &Digest::of(b"same immutable template"))
    );
    let tenant = workspace.tenant(&tenant()).unwrap();
    assert_eq!(
        tenant.read_cas(&digests[0], 1024).unwrap(),
        b"same immutable template"
    );
    assert!(matches!(
        tenant.read_cas(&digests[0], 1),
        Err(Error::TooLarge)
    ));
    assert!(matches!(
        tenant.put_cas(b"too big", 1),
        Err(Error::TooLarge)
    ));
    std::fs::write(
        path.join("tenants/tenant-a/cas").join(digests[0].as_str()),
        b"tampered",
    )
    .unwrap();
    assert!(matches!(
        tenant.read_cas(&digests[0], 1024),
        Err(Error::Integrity)
    ));
    assert!(matches!(
        tenant.put_cas(b"same immutable template", 1024),
        Err(Error::Integrity)
    ));
    assert_eq!(
        std::fs::read_dir(path.join("tenants/tenant-a/staging"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn artifact_receipts_are_scoped_and_cache_never_clobbers() {
    let temp = tempfile::tempdir().unwrap();
    let path = root(&temp);
    let workspace = Workspace::open(&path).unwrap();
    let tenant_a = workspace.tenant(&tenant()).unwrap();
    let tenant_b_id = TenantId::parse("tenant-b").unwrap();
    let tenant_b = workspace.tenant(&tenant_b_id).unwrap();
    let artifact = tenant_a.publish_artifact(b"output", 1024).unwrap();
    assert!(workspace.owns_publication(&tenant(), &artifact));
    assert!(!workspace.owns_publication(&tenant_b_id, &artifact));
    assert_eq!(
        tenant_a
            .read_artifact(artifact.id(), artifact.digest(), 1024)
            .unwrap(),
        b"output"
    );
    assert!(
        tenant_b
            .read_artifact(artifact.id(), artifact.digest(), 1024)
            .is_err()
    );
    let key = Digest::of(b"engine + input + options");
    tenant_a.put_cache(&key, b"cached", 100).unwrap();
    assert!(tenant_a.put_cache(&key, b"overwrite", 100).is_err());
    assert_eq!(tenant_a.read_cache(&key, 100).unwrap(), b"cached");
    tenant_a.remove_cache(&key).unwrap();
    tenant_a.remove_cache(&key).unwrap();
    tenant_a.remove_artifact(artifact.id()).unwrap();
    assert!(
        tenant_a
            .read_artifact(artifact.id(), artifact.digest(), 1024)
            .is_err()
    );
}

#[test]
fn task_directory_keeps_the_instance_lock_until_explicit_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let path = root(&temp);
    let workspace = Workspace::open(&path).unwrap();
    let task = workspace.create_task_directory(&tenant()).unwrap();
    let scratch = task.path().to_owned();
    task.dir().write("work.txt", b"private execution").unwrap();
    drop(workspace);
    assert!(matches!(Workspace::open(&path), Err(Error::InUse)));
    assert!(scratch.is_dir());
    task.close().unwrap();
    assert!(!scratch.exists());
    Workspace::open(&path).unwrap();
}

#[test]
fn scratch_cleanup_unlinks_symlinks_without_removing_external_data() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let path = root(&temp);
    let workspace = Workspace::open(&path).unwrap();
    let task = workspace.create_task_directory(&tenant()).unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("preserve.txt"), b"preserve").unwrap();
    symlink(&outside, task.path().join("link")).unwrap();
    let scratch = task.path().to_owned();
    drop(task);
    assert!(!scratch.exists());
    assert_eq!(
        std::fs::read(outside.join("preserve.txt")).unwrap(),
        b"preserve"
    );
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn private_file(path: &std::path::Path, bytes: &[u8]) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    #[test]
    fn permissions_are_private_and_insecure_existing_entries_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let path = root(&temp);
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(Workspace::open(&path), Err(Error::Permissions)));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let workspace = Workspace::open(&path).unwrap();
        let tenant = workspace.tenant(&tenant()).unwrap();
        let artifact = tenant.publish_artifact(b"private", 100).unwrap();
        for entry in [
            path.clone(),
            path.join("state"),
            path.join("tenants/tenant-a/staging"),
        ] {
            assert_eq!(std::fs::metadata(entry).unwrap().mode() & 0o777, 0o700);
        }
        for entry in [
            path.join("service.lock"),
            path.join("state/jobs.db"),
            path.join("tenants/tenant-a/outputs")
                .join(artifact.id().as_str()),
        ] {
            assert_eq!(std::fs::metadata(entry).unwrap().mode() & 0o777, 0o600);
        }
        let input = path.join("tenants/tenant-a/inbox/public.docx");
        private_file(&input, b"content");
        std::fs::set_permissions(&input, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            tenant.read_inbox(&InboxName::parse("public.docx").unwrap(), 100),
            Err(Error::Permissions)
        ));
    }

    #[test]
    fn root_state_and_tenant_directory_symlinks_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().canonicalize().unwrap().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = temp.path().canonicalize().unwrap().join("link");
        symlink(&outside, &link).unwrap();
        assert!(Workspace::open(&link).is_err());
        let path = root(&temp);
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&outside, path.join("state")).unwrap();
        assert!(Workspace::open(&path).is_err());
        std::fs::remove_file(path.join("state")).unwrap();
        let workspace = Workspace::open(&path).unwrap();
        symlink(&outside, path.join("tenants/tenant-a")).unwrap();
        assert!(workspace.tenant(&tenant()).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn symlinks_hardlinks_and_fifos_cannot_be_read_as_inbox_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = root(&temp);
        let workspace = Workspace::open(&path).unwrap();
        let tenant = workspace.tenant(&tenant()).unwrap();
        let outside = temp.path().join("outside");
        private_file(&outside, b"host secret");
        let inbox = path.join("tenants/tenant-a/inbox");
        symlink(&outside, inbox.join("symlink.docx")).unwrap();
        std::fs::hard_link(&outside, inbox.join("hardlink.docx")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            inbox.join("fifo.docx"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .unwrap();
        for name in ["symlink.docx", "hardlink.docx", "fifo.docx"] {
            assert!(
                tenant
                    .read_inbox(&InboxName::parse(name).unwrap(), 1024)
                    .is_err(),
                "{name}"
            );
        }
        assert_eq!(std::fs::read(outside).unwrap(), b"host secret");
    }

    #[test]
    fn directory_swap_race_never_reads_outside_capability() {
        let temp = tempfile::tempdir().unwrap();
        let path = root(&temp);
        let workspace = Workspace::open(&path).unwrap();
        let tenant = workspace.tenant(&tenant()).unwrap();
        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        private_file(&outside.join("input.docx"), b"secret");
        let inbox = path.join("tenants/tenant-a/inbox");
        private_file(&inbox.join("input.docx"), b"allowed");
        let moved = path.join("tenants/tenant-a/original-inbox");
        let thread = std::thread::spawn(move || {
            for _ in 0..128 {
                std::fs::rename(&inbox, &moved).unwrap();
                symlink(&outside, &inbox).unwrap();
                std::fs::remove_file(&inbox).unwrap();
                std::fs::rename(&moved, &inbox).unwrap();
            }
        });
        for _ in 0..128 {
            assert_eq!(
                tenant
                    .read_inbox(&InboxName::parse("input.docx").unwrap(), 1024)
                    .unwrap(),
                b"allowed"
            );
        }
        thread.join().unwrap();
    }
}
