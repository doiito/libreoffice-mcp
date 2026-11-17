#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
use std::sync::Arc;

fn tenant() -> TenantId {
    TenantId::parse("storage-tenant").unwrap()
}
fn request(reserve_bytes: u64) -> Submission {
    Submission {
        tenant: tenant(),
        operation: Operation::Fill,
        input_digest: Digest::of(b"input"),
        engine_revision: Digest::of(b"engine"),
        context: CanonicalJson::parse("{}").unwrap(),
        body: CanonicalJson::parse("{}").unwrap(),
        idempotency_key: None,
        reserve_bytes,
        timeout_ms: 1000,
    }
}
fn open(workspace: Arc<Workspace>, capacity: u64) -> JobStore {
    JobStore::open(
        workspace,
        StorePolicy {
            max_storage_bytes: capacity,
            max_tenant_storage_bytes: capacity,
            ..Default::default()
        },
        Arc::new(SystemClock),
    )
    .unwrap()
}
fn count(workspace: &Workspace, table: &str) -> i64 {
    assert!(["storage_publications", "cas_objects"].contains(&table));
    rusqlite::Connection::open(workspace.database_path())
        .unwrap()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn cancelled_publication_keeps_quota_until_workspace_confirmed_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 150);
    store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let bytes = vec![7; 80];
    let plan = files.plan_artifact(&bytes, 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    let second = files.plan_artifact(b"second", 100).unwrap();
    assert!(
        store.prepare_publication(&lease, &second).is_err(),
        "one publication per attempt prevents spending the same reservation twice"
    );
    let receipt = files.publish_planned(&plan, &bytes, 100).unwrap();
    store.cancel(&tenant(), lease.id()).unwrap();
    assert!(matches!(store.enqueue(request(100)), Err(Error::Capacity)));
    assert!(matches!(
        store.succeed(&lease, &CanonicalJson::parse("{}").unwrap(), Some(&receipt)),
        Err(Error::StaleLease)
    ));
    let other = Workspace::open(&temp.path().canonicalize().unwrap().join("other")).unwrap();
    let foreign = other
        .tenant(&tenant())
        .unwrap()
        .delete_artifact(receipt.id())
        .unwrap();
    assert!(matches!(
        store.discard_publication(&tenant(), &foreign),
        Err(Error::Invalid(_))
    ));
    assert_eq!(count(&workspace, "storage_publications"), 1);
    let deleted = files.delete_artifact(receipt.id()).unwrap();
    store.discard_publication(&tenant(), &deleted).unwrap();
    assert_eq!(count(&workspace, "storage_publications"), 0);
    store.enqueue(request(100)).unwrap();
}

#[test]
fn restart_reclaims_a_confirmed_orphan_and_recovers_its_job_without_republishing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("data");
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = open(workspace.clone(), 150);
    let job = store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(b"orphan", 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    files.publish_planned(&plan, b"orphan", 100).unwrap();
    assert_eq!(count(&workspace, "storage_publications"), 1);
    // Another connection shares the current process owner; it must not sweep
    // this attempt while it may still be publishing.
    drop(open(workspace.clone(), 150));
    assert_eq!(count(&workspace, "storage_publications"), 1);
    drop(files);
    drop(store);
    drop(workspace);
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = open(workspace.clone(), 150);
    assert_eq!(count(&workspace, "storage_publications"), 0);
    assert_eq!(
        store.status(&tenant(), &job.id).unwrap().state,
        JobState::Queued
    );
    assert!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .read_artifact(plan.id(), plan.digest(), 100)
            .is_err()
    );
    assert!(
        std::fs::read_dir(root.join("tenants/storage-tenant/outputs"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn template_import_reserves_before_io_and_never_rebinds_shared_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 10);
    let name = InboxName::parse("common.docx").unwrap();
    assert!(matches!(
        store.import_template(&tenant(), &name, b"oversize-object", 100),
        Err(Error::Capacity)
    ));
    assert_eq!(count(&workspace, "storage_publications"), 0);
    assert_eq!(count(&workspace, "cas_objects"), 0);
    assert!(
        std::fs::read_dir(
            workspace
                .database_path()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("tenants/storage-tenant/cas")
        )
        .unwrap()
        .next()
        .is_none()
    );
    let first = store
        .import_template(&tenant(), &name, b"original", 100)
        .unwrap();
    assert_eq!(
        store
            .import_template(&tenant(), &name, b"changed", 100)
            .unwrap(),
        first
    );
    assert_eq!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .read_cas(&first, 100)
            .unwrap(),
        b"original"
    );
    store
        .import_template(
            &tenant(),
            &InboxName::parse("copy.docx").unwrap(),
            b"original",
            100,
        )
        .unwrap();
    assert_eq!(count(&workspace, "cas_objects"), 1);
    assert_eq!(count(&workspace, "storage_publications"), 0);
}

#[test]
fn concurrent_connections_import_one_immutable_template_binding() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let stores: Vec<_> = (0..8).map(|_| open(workspace.clone(), 1000)).collect();
    let gate = Arc::new(std::sync::Barrier::new(stores.len()));
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = stores
            .into_iter()
            .enumerate()
            .map(|(index, store)| {
                let gate = gate.clone();
                scope.spawn(move || {
                    let bytes = format!("candidate-{index}");
                    gate.wait();
                    store
                        .import_template(
                            &tenant(),
                            &InboxName::parse("common.docx").unwrap(),
                            bytes.as_bytes(),
                            100,
                        )
                        .unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(results.iter().all(|digest| digest == &results[0]));
    let bytes = workspace
        .tenant(&tenant())
        .unwrap()
        .read_cas(&results[0], 100)
        .unwrap();
    assert!((0..8).any(|i| bytes == format!("candidate-{i}").as_bytes()));
    assert_eq!(count(&workspace, "cas_objects"), 1);
    assert_eq!(count(&workspace, "storage_publications"), 0);
    let store = open(workspace, 1000);
    assert_eq!(
        store
            .import_template(
                &tenant(),
                &InboxName::parse("common.docx").unwrap(),
                b"later overwrite",
                100
            )
            .unwrap(),
        results[0]
    );
}

#[test]
fn success_commits_artifact_and_clears_its_publication_journal_together() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 150);
    let job = store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(b"result", 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    assert!(files.publish_planned(&plan, b"forged", 100).is_err());
    let receipt = files.publish_planned(&plan, b"result", 100).unwrap();
    store
        .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), Some(&receipt))
        .unwrap();
    assert_eq!(count(&workspace, "storage_publications"), 0);
    assert_eq!(
        store.artifact(&tenant(), &job.id).unwrap().digest,
        *plan.digest()
    );
    assert!(
        !store.abort_publication(&tenant(), &receipt).unwrap(),
        "commit error cleanup must preserve an already registered artifact"
    );
    assert_eq!(
        files
            .read_artifact(receipt.id(), receipt.digest(), 100)
            .unwrap(),
        b"result"
    );
}

#[test]
fn aborting_publication_cannot_complete_even_with_a_current_native_lease() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 150);
    store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(b"result", 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    let receipt = files.publish_planned(&plan, b"result", 100).unwrap();
    let db = rusqlite::Connection::open(workspace.database_path()).unwrap();
    db.execute("UPDATE storage_publications SET state='aborting'", [])
        .unwrap();
    let complete = || {
        store.succeed_native(
            &lease,
            &CanonicalJson::parse("{}").unwrap(),
            Some(&receipt),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        )
    };
    assert!(matches!(complete(), Err(Error::Invalid(_))));
    assert_eq!(count(&workspace, "storage_publications"), 1);
    assert!(store.abort_publication(&tenant(), &receipt).unwrap());
    assert!(matches!(complete(), Err(Error::Invalid(_))));
    assert_eq!(count(&workspace, "storage_publications"), 0);
}

#[test]
fn success_and_cleanup_race_preserves_exactly_the_committed_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = Arc::new(open(workspace.clone(), 150));
    let job = store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(b"result", 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    let receipt = files.publish_planned(&plan, b"result", 100).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let completion = {
        let barrier = barrier.clone();
        let store = store.clone();
        let receipt = receipt.clone();
        std::thread::spawn(move || {
            barrier.wait();
            store.succeed_native(
                &lease,
                &CanonicalJson::parse("{}").unwrap(),
                Some(&receipt),
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            )
        })
    };
    barrier.wait();
    let deleted = store.abort_publication(&tenant(), &receipt).unwrap();
    let completed = completion.join().unwrap();
    if deleted {
        assert!(completed.is_err());
        assert!(store.artifact(&tenant(), &job.id).is_err());
        assert!(
            files
                .read_artifact(receipt.id(), receipt.digest(), 100)
                .is_err()
        );
    } else {
        completed.unwrap();
        assert_eq!(
            store.artifact(&tenant(), &job.id).unwrap().id,
            *receipt.id()
        );
        assert_eq!(
            files
                .read_artifact(receipt.id(), receipt.digest(), 100)
                .unwrap(),
            b"result"
        );
    }
}

#[test]
fn metadata_budget_counts_installing_fence_once_and_retains_the_sealed_marker() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 200);
    store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(&[7; 80], 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    let db = rusqlite::Connection::open(workspace.database_path()).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    let insert = "INSERT INTO object_fences(tenant,id,original_digest,original_size,marker_digest,marker_size,state,created_at,publication_kind) VALUES(?1,?2,?3,80,?4,20,'installing',0,?5)";
    let marker = Digest::of(b"01234567890123456789");
    assert!(
        db.execute(
            insert,
            rusqlite::params![
                tenant().as_str(),
                plan.id().as_str(),
                plan.digest().as_str(),
                marker.as_str(),
                Option::<&str>::None
            ]
        )
        .is_err(),
        "NULL cannot bypass the installing-publication constraint"
    );
    db.execute(
        insert,
        rusqlite::params![
            tenant().as_str(),
            plan.id().as_str(),
            plan.digest().as_str(),
            marker.as_str(),
            "artifact"
        ],
    )
    .unwrap();
    assert!(
        db.execute("DELETE FROM storage_publications", []).is_err(),
        "installing fences cannot lose their original reservation"
    );
    store.cancel(&tenant(), lease.id()).unwrap();
    store.enqueue(request(120)).unwrap();
    assert!(
        matches!(store.enqueue(request(1)), Err(Error::Capacity)),
        "80-byte original and 20-byte installing marker occupy one key"
    );
    db.execute_batch("BEGIN; UPDATE object_fences SET state='sealed',publication_kind=NULL; DELETE FROM storage_publications; COMMIT;").unwrap();
    store.enqueue(request(60)).unwrap();
    assert!(matches!(store.enqueue(request(1)), Err(Error::Capacity)));
    store.cleanup().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM object_fences", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1,
        "normal TTL cleanup never deletes permanent fences"
    );
}

#[test]
fn metadata_budget_counts_cas_source_after_registration_until_source_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 100);
    let digest = Digest::of(b"12345678901234567890");
    let db = rusqlite::Connection::open(workspace.database_path()).unwrap();
    db.execute("INSERT INTO storage_publications(kind,id,tenant,digest,size,owner,created_at,escrow_bytes) VALUES('cas',?1,?2,?1,20,'test',0,40)",rusqlite::params![digest.as_str(),tenant().as_str()]).unwrap();
    db.execute("INSERT INTO cas_import_sources(tenant,digest,phase,can_abandon) VALUES(?1,?2,'committed',1)",rusqlite::params![tenant().as_str(),digest.as_str()]).unwrap();
    db.execute(
        "INSERT INTO cas_objects VALUES(?1,?2,20,0)",
        rusqlite::params![tenant().as_str(), digest.as_str()],
    )
    .unwrap();
    store.enqueue(request(60)).unwrap();
    assert!(
        matches!(store.enqueue(request(1)), Err(Error::Capacity)),
        "registered CAS and pending local source total 40, not 60 or 20"
    );
}

#[test]
fn retry_is_rejected_when_an_unconfirmed_old_attempt_consumes_the_reserved_space() {
    let temp = tempfile::tempdir().unwrap();
    let workspace =
        Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap());
    let store = open(workspace.clone(), 150);
    let job = store.enqueue(request(100)).unwrap();
    let lease = store.claim().unwrap().unwrap();
    let files = workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(&[7; 80], 100).unwrap();
    store.prepare_publication(&lease, &plan).unwrap();
    assert_eq!(
        store.fail(&lease, FailureCode::WorkerLost).unwrap(),
        JobState::Queued
    );
    assert!(
        store.claim().unwrap().is_none(),
        "a retry must not overcommit its old attempt's retained bytes"
    );
    let failed = store.status(&tenant(), &job.id).unwrap();
    assert_eq!(failed.state, JobState::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("STORAGE_CAPACITY"));
    assert_eq!(count(&workspace, "storage_publications"), 1);
}
