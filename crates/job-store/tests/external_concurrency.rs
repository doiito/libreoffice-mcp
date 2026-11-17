#![cfg(unix)]

//! Real independent-connection races. Each run owns a fresh database supplied
//! by the project orchestrator; no mock executor or production fault switch.

#[path = "support/external_database.rs"]
mod external_database;

use lomcp_job_store::*;
use lomcp_workspace::{Digest, DocumentName, InboxName, TenantId, Workspace};
use std::path::PathBuf;
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicI64, Ordering},
};

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn json(value: &str) -> CanonicalJson {
    CanonicalJson::parse(value).unwrap()
}

fn request(tenant: &str, key: Option<String>, reserve_bytes: u64) -> Submission {
    Submission {
        tenant: TenantId::parse(tenant).unwrap(),
        operation: Operation::Analyze,
        input_digest: Digest::of(b"external-concurrency-input"),
        engine_revision: Digest::of(b"external-concurrency-engine"),
        context: json("{}"),
        body: json("{}"),
        idempotency_key: key,
        reserve_bytes,
        timeout_ms: 120_000,
    }
}

fn race<T: Send>(
    stores: &[Arc<JobStore>],
    operation: impl Fn(&JobStore, usize) -> T + Sync,
) -> Vec<T> {
    let barrier = Barrier::new(stores.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = stores
            .iter()
            .enumerate()
            .map(|(index, store)| {
                let barrier = &barrier;
                let operation = &operation;
                scope.spawn(move || {
                    barrier.wait();
                    operation(store, index)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    })
}

fn complete_document(
    workspace: &Workspace,
    store: &JobStore,
    lease: &Lease,
    bytes: &[u8],
) -> Result<(), Error> {
    let files = workspace.tenant(lease.tenant()).unwrap();
    let plan = files.plan_artifact(bytes, 1024).unwrap();
    store.prepare_publication(lease, &plan)?;
    let receipt = files.publish_planned(&plan, bytes, 1024).unwrap();
    let result = store.succeed_native(
        lease,
        &json(r#"{"document":{"saved":false}}"#),
        Some(&receipt),
        DOCX,
    );
    if result.is_err() {
        store.abort_publication(lease.tenant(), &receipt).unwrap();
    }
    result
}

#[test]
#[ignore = "requires repository database_concurrency_e2e.py orchestration"]
fn independent_connections_preserve_all_compound_writer_invariants() {
    let (database, _) = external_database::database();
    let parent = PathBuf::from(external_database::required(
        "LOMCP_TEST_DATABASE_WORKSPACE_PARENT",
    ));
    let workspace =
        Arc::new(Workspace::open(&parent.canonicalize().unwrap().join("workspace")).unwrap());
    let clock = Arc::new(TestClock(AtomicI64::new(1_800_000_000_000)));
    let policy = StorePolicy {
        max_active_jobs: 4,
        max_tenant_active_jobs: 2,
        max_storage_bytes: 8192,
        max_tenant_storage_bytes: 4096,
        lease_ms: 30_000,
        dedupe_ttl_ms: 86_400_000,
        result_ttl_ms: 86_400_000,
        artifact_ttl_ms: 86_400_000,
        audit_ttl_ms: 172_800_000,
        max_attempts: 2,
    };
    let stores: Vec<_> = (0..8)
        .map(|_| {
            Arc::new(
                JobStore::open_with_database(
                    workspace.clone(),
                    policy.clone(),
                    clock.clone(),
                    &database,
                )
                .unwrap(),
            )
        })
        .collect();
    let tenant = TenantId::parse("race-tenant").unwrap();

    let duplicate = race(&stores, |store, _| {
        store
            .enqueue(request("race-tenant", Some("duplicate-key".into()), 0))
            .unwrap()
    });
    assert_eq!(duplicate.iter().filter(|row| !row.reused).count(), 1);
    assert!(duplicate.iter().all(|row| row.id == duplicate[0].id));
    let mut claims: Vec<_> = race(&stores, |store, _| store.claim().unwrap())
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(claims.len(), 1);
    let lease = claims.pop().unwrap();
    race(&stores, |store, _| {
        store.heartbeat(&lease, Stage::Computing).unwrap()
    });
    let audit = stores[0].audit_page(&tenant, lease.id(), 0, 100).unwrap();
    assert!(
        audit
            .windows(2)
            .all(|pair| pair[1].sequence == pair[0].sequence + 1)
    );

    let terminal = race(&stores[..2], |store, index| {
        if index == 0 {
            store.succeed(&lease, &json(r#"{"ok":true}"#), None)
        } else {
            store.cancel(&tenant, lease.id()).map(|_| ())
        }
    });
    assert!(
        terminal
            .iter()
            .all(|row| row.is_ok() || matches!(row, Err(Error::StaleLease)))
    );
    assert!(matches!(
        stores[0].status(&tenant, lease.id()).unwrap().state,
        JobState::Succeeded | JobState::Cancelled
    ));

    // Queue and storage quotas are separate scenarios. Exact loser errors are
    // required; uniqueness/deadlock failures cannot masquerade as capacity.
    for (per_tenant, reserved_bytes, winners) in [
        (true, 0, 2),
        (false, 0, 4),
        (true, 3000, 1),
        (false, 3000, 2),
    ] {
        let results = race(&stores, |store, index| {
            let name = if per_tenant {
                "race-tenant".into()
            } else {
                format!("tenant-{index}")
            };
            let result = store.enqueue(request(&name, None, reserved_bytes));
            (TenantId::parse(name).unwrap(), result)
        });
        assert_eq!(
            results.iter().filter(|(_, row)| row.is_ok()).count(),
            winners
        );
        assert!(
            results
                .iter()
                .all(|(_, row)| row.is_ok() || matches!(row, Err(Error::Capacity)))
        );
        for (tenant, row) in results {
            if let Ok(job) = row {
                stores[0].cancel(&tenant, &job.id).unwrap();
            }
        }
    }

    let original = stores[0].enqueue(request("race-tenant", None, 0)).unwrap();
    let old = stores[0].claim().unwrap().unwrap();
    clock.0.fetch_add(policy.lease_ms, Ordering::SeqCst);
    assert_eq!(stores[1].recover_expired_leases().unwrap(), 1);
    let current = stores[1].claim().unwrap().unwrap();
    assert_eq!(current.id(), &original.id);
    assert_eq!(current.attempt(), 2);
    assert!(matches!(
        stores[2].heartbeat(&old, Stage::Computing),
        Err(Error::StaleLease)
    ));
    assert!(matches!(
        stores[2].succeed(&old, &json("{}"), None),
        Err(Error::StaleLease)
    ));
    stores[2].succeed(&current, &json("{}"), None).unwrap();

    let alias = InboxName::parse("shared-race.docx").unwrap();
    let imports = race(&stores, |store, index| {
        store
            .import_template(
                &tenant,
                &alias,
                format!("template-{index}").as_bytes(),
                1024,
            )
            .unwrap()
    });
    assert!(imports.iter().all(|digest| digest == &imports[0]));
    assert_eq!(
        stores[0].resolve_template(&tenant, &alias).unwrap(),
        imports[0]
    );

    let mut create = request("race-tenant", Some("create-file".into()), 512);
    create.operation = Operation::Document;
    let created = stores[0]
        .enqueue_native(
            create,
            NativeAdmission {
                source: InputRef::Empty,
                target: Some(WriteTarget::New(
                    DocumentName::parse("revision-race.docx").unwrap(),
                )),
            },
        )
        .unwrap();
    let create_lease = stores[0].claim().unwrap().unwrap();
    assert_eq!(create_lease.id(), &created.id);
    complete_document(&workspace, &stores[0], &create_lease, b"version one").unwrap();
    let file = stores[0]
        .open_document_named(&tenant, &DocumentName::parse("revision-race.docx").unwrap())
        .unwrap();
    let mut leases = Vec::new();
    for index in 0..2 {
        let mut save = request("race-tenant", Some(format!("save-race-{index}")), 512);
        save.operation = Operation::Document;
        stores[0]
            .enqueue_native(
                save,
                NativeAdmission {
                    source: InputRef::Document(file.id.clone()),
                    target: Some(WriteTarget::Save {
                        id: file.id.clone(),
                        expected_revision: 1,
                    }),
                },
            )
            .unwrap();
        leases.push(stores[0].claim().unwrap().unwrap());
    }
    let saves = race(&stores[..2], |store, index| {
        let lease = &leases[index];
        let pin = store.job_input(lease).unwrap().unwrap();
        assert_eq!(pin.artifact.digest, Digest::of(b"version one"));
        let result = complete_document(
            &workspace,
            store,
            lease,
            format!("version two {index}").as_bytes(),
        );
        if matches!(result, Err(Error::DocumentConflict)) {
            store.fail(lease, FailureCode::DocumentConflict).unwrap();
        }
        result
    });
    assert_eq!(saves.iter().filter(|row| row.is_ok()).count(), 1);
    assert_eq!(
        saves
            .iter()
            .filter(|row| matches!(row, Err(Error::DocumentConflict)))
            .count(),
        1
    );
    assert_eq!(
        stores[0].open_document(&tenant, &file.id).unwrap().revision,
        2
    );
    assert!(stores.iter().all(|store| store.health().is_ok()));
}
