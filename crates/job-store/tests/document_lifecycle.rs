#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{ArtifactId, Digest, DocumentId, DocumentName, TenantId, Workspace};
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicI64, Ordering},
};
const MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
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
            clock: Arc::new(TestClock(AtomicI64::new(1_700_000_000_000))),
            policy: StorePolicy {
                lease_ms: 100,
                result_ttl_ms: 20,
                artifact_ttl_ms: 50,
                dedupe_ttl_ms: 500,
                audit_ttl_ms: 1000,
                max_storage_bytes: 1000000,
                max_tenant_storage_bytes: 1000000,
                ..StorePolicy::default()
            },
        }
    }
    fn store(&self) -> JobStore {
        JobStore::open(
            self.workspace.clone(),
            self.policy.clone(),
            self.clock.clone(),
        )
        .unwrap()
    }
    fn advance(&self, ms: i64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
    }
}
fn tenant() -> TenantId {
    TenantId::parse("a").unwrap()
}
fn request(reference: &str, key: &str, extra: &str) -> Submission {
    Submission {
        tenant: tenant(),
        operation: Operation::Document,
        input_digest: Digest::of(reference.as_bytes()),
        engine_revision: Digest::of(b"engine"),
        context: CanonicalJson::parse("{\"schema\":\"native/v2\"}").unwrap(),
        body: CanonicalJson::parse(&serde_json::json!({"intent":extra}).to_string()).unwrap(),
        idempotency_key: Some(key.into()),
        reserve_bytes: 512,
        timeout_ms: 1000,
    }
}
fn complete(
    f: &Fixture,
    store: &JobStore,
    lease: &Lease,
    bytes: &[u8],
) -> Result<ArtifactId, Error> {
    let files = f.workspace.tenant(&tenant()).unwrap();
    let plan = files.plan_artifact(bytes, 1024).unwrap();
    store.prepare_publication(lease, &plan)?;
    let receipt = files.publish_planned(&plan, bytes, 1024).unwrap();
    let result = store.succeed_native(
        lease,
        &CanonicalJson::parse("{\"document\":{\"saved\":false}}").unwrap(),
        Some(&receipt),
        MIME,
    );
    if result.is_err() {
        store.abort_publication(&tenant(), &receipt).unwrap();
    }
    result.map(|_| receipt.id().clone())
}
fn create(f: &Fixture, store: &JobStore, name: &str, key: &str, bytes: &[u8]) -> DocumentView {
    let job = store
        .enqueue_native(
            request("", key, name),
            NativeAdmission {
                source: InputRef::Empty,
                target: Some(WriteTarget::New(DocumentName::parse(name).unwrap())),
            },
        )
        .unwrap();
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &job.id);
    complete(f, store, &lease, bytes).unwrap();
    store
        .open_document_named(&tenant(), &DocumentName::parse(name).unwrap())
        .unwrap()
}
#[test]
fn named_file_persists_after_job_artifact_and_audit_ttl_then_reopens_with_downloadable_bytes() {
    let f = Fixture::new();
    let store = f.store();
    let file = create(&f, &store, "原件.docx", "create", b"original bytes");
    f.advance(2000);
    store.cleanup().unwrap();
    assert!(store.artifact_deletions(100).unwrap().is_empty());
    let artifact = store.artifact_by_id(&tenant(), &file.artifact.id).unwrap();
    assert_eq!(artifact.digest, Digest::of(b"original bytes"));
    assert_eq!(
        f.workspace
            .tenant(&tenant())
            .unwrap()
            .read_artifact(&artifact.id, &artifact.digest, 1024)
            .unwrap(),
        b"original bytes"
    );
    drop(store);
    let reopened = f.store();
    assert_eq!(
        reopened
            .open_document(&tenant(), &file.id)
            .unwrap()
            .revision,
        1
    );
    assert_eq!(
        reopened.list_documents(&tenant(), None, 100).unwrap().len(),
        1
    );
}
#[test]
fn concurrent_same_revision_saves_have_one_winner_and_preserve_the_losers_input_snapshot() {
    let f = Arc::new(Fixture::new());
    let store = f.store();
    let file = create(&f, &store, "shared.docx", "create", b"version one");
    let mut leases = Vec::new();
    for key in ["save-a", "save-b"] {
        store
            .enqueue_native(
                request(file.id.as_str(), key, key),
                NativeAdmission {
                    source: InputRef::Document(file.id.clone()),
                    target: Some(WriteTarget::Save {
                        id: file.id.clone(),
                        expected_revision: 1,
                    }),
                },
            )
            .unwrap();
        leases.push(store.claim().unwrap().unwrap());
    }
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = leases
        .into_iter()
        .map(|lease| {
            let f = f.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let store = f.store();
                barrier.wait();
                let pin = store.job_input(&lease).unwrap().unwrap();
                assert_eq!(pin.artifact.digest, Digest::of(b"version one"));
                let result = complete(&f, &store, &lease, lease.id().as_str().as_bytes());
                if matches!(result, Err(Error::DocumentConflict)) {
                    store.fail(&lease, FailureCode::DocumentConflict).unwrap();
                }
                result
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Error::DocumentConflict)))
            .count(),
        1
    );
    let saved = store.open_document(&tenant(), &file.id).unwrap();
    assert_eq!(saved.revision, 2);
    let replay = store
        .peek_native(&request(file.id.as_str(), "save-a", "save-a"))
        .unwrap()
        .unwrap();
    assert!(replay.reused);
    assert!(matches!(
        store.enqueue_native(
            request(file.id.as_str(), "new-key", "stale"),
            NativeAdmission {
                source: InputRef::Document(file.id.clone()),
                target: Some(WriteTarget::Save {
                    id: file.id.clone(),
                    expected_revision: 1
                })
            }
        ),
        Err(Error::DocumentConflict)
    ));
}
#[test]
fn name_collision_casefold_and_same_name_completion_race_never_overwrite_a_saved_file() {
    let f = Fixture::new();
    let store = f.store();
    let a = store
        .enqueue_native(
            request("", "a", "a"),
            NativeAdmission {
                source: InputRef::Empty,
                target: Some(WriteTarget::New(
                    DocumentName::parse("Result.docx").unwrap(),
                )),
            },
        )
        .unwrap();
    let b = store
        .enqueue_native(
            request("", "b", "b"),
            NativeAdmission {
                source: InputRef::Empty,
                target: Some(WriteTarget::New(
                    DocumentName::parse("result.DOCX").unwrap(),
                )),
            },
        )
        .unwrap();
    let first = store.claim().unwrap().unwrap();
    let second = store.claim().unwrap().unwrap();
    assert_eq!(first.id(), &a.id);
    assert_eq!(second.id(), &b.id);
    let artifact = complete(&f, &store, &first, b"winner").unwrap();
    assert!(matches!(
        complete(&f, &store, &second, b"loser"),
        Err(Error::DocumentConflict)
    ));
    store.fail(&second, FailureCode::DocumentConflict).unwrap();
    let file = store
        .open_document_named(&tenant(), &DocumentName::parse("RESULT.docx").unwrap())
        .unwrap();
    assert_eq!(file.artifact.id, artifact);
    assert_eq!(file.name.as_str(), "Result.docx");
    assert_eq!(file.revision, 1);
    assert_eq!(store.list_documents(&tenant(), None, 100).unwrap().len(), 1);
}
#[test]
fn active_inputs_pin_expiring_drafts_but_cannot_resurrect_an_outbox_object() {
    let f = Fixture::new();
    let store = f.store();
    let base = create(&f, &store, "source.docx", "create", b"source");
    store
        .enqueue_native(
            request(base.id.as_str(), "draft", "draft"),
            NativeAdmission {
                source: InputRef::Document(base.id.clone()),
                target: None,
            },
        )
        .unwrap();
    let lease = store.claim().unwrap().unwrap();
    let draft = complete(&f, &store, &lease, b"draft").unwrap();
    let reader = store
        .enqueue_native(
            request(draft.as_str(), "reader", "read"),
            NativeAdmission {
                source: InputRef::Artifact(draft.clone()),
                target: None,
            },
        )
        .unwrap();
    f.advance(60);
    store.cleanup().unwrap();
    assert!(store.artifact_deletions(100).unwrap().is_empty());
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &reader.id);
    assert_eq!(store.job_input(&lease).unwrap().unwrap().artifact.id, draft);
    store.fail(&lease, FailureCode::InvalidInput).unwrap();
    store.cleanup().unwrap();
    let deletions = store.artifact_deletions(100).unwrap();
    assert_eq!(deletions.len(), 1);
    assert_eq!(deletions[0].id, draft);
    assert!(
        store
            .enqueue_native(
                request(draft.as_str(), "resurrect", "read"),
                NativeAdmission {
                    source: InputRef::Artifact(draft),
                    target: None
                }
            )
            .is_err()
    );
    store.delete_artifact(&deletions[0]).unwrap();
    assert!(store.open_document(&tenant(), &base.id).is_ok());
}
#[test]
fn source_head_is_frozen_and_idempotency_replays_before_resolving_a_moved_head() {
    let f = Fixture::new();
    let store = f.store();
    let file = create(&f, &store, "source.docx", "create", b"v1");
    store
        .enqueue_native(
            request(file.id.as_str(), "reader", "reader"),
            NativeAdmission {
                source: InputRef::Document(file.id.clone()),
                target: None,
            },
        )
        .unwrap();
    let reader = store.claim().unwrap().unwrap();
    store
        .enqueue_native(
            request(file.id.as_str(), "save", "save"),
            NativeAdmission {
                source: InputRef::Document(file.id.clone()),
                target: Some(WriteTarget::Save {
                    id: file.id.clone(),
                    expected_revision: 1,
                }),
            },
        )
        .unwrap();
    let writer = store.claim().unwrap().unwrap();
    complete(&f, &store, &writer, b"v2").unwrap();
    assert_eq!(
        store.open_document(&tenant(), &file.id).unwrap().revision,
        2
    );
    let source = store.job_input(&reader).unwrap().unwrap();
    assert_eq!(source.revision, Some(1));
    assert_eq!(source.artifact.id, file.artifact.id);
    assert!(
        store
            .peek_native(&request(file.id.as_str(), "save", "save"))
            .unwrap()
            .unwrap()
            .reused
    );
    assert!(matches!(
        store.peek_native(&request(file.id.as_str(), "save", "changed")),
        Err(Error::IdempotencyConflict)
    ));
    store.fail(&reader, FailureCode::InvalidInput).unwrap();
}
#[test]
fn cancellation_and_foreign_tenant_ids_cannot_change_file_or_pin_foreign_artifacts() {
    let f = Fixture::new();
    let store = f.store();
    let file = create(&f, &store, "safe.docx", "create", b"safe");
    let job = store
        .enqueue_native(
            request(file.id.as_str(), "save", "save"),
            NativeAdmission {
                source: InputRef::Document(file.id.clone()),
                target: Some(WriteTarget::Save {
                    id: file.id.clone(),
                    expected_revision: 1,
                }),
            },
        )
        .unwrap();
    let lease = store.claim().unwrap().unwrap();
    store.cancel(&tenant(), &job.id).unwrap();
    assert!(matches!(
        complete(&f, &store, &lease, b"wrong"),
        Err(Error::StaleLease)
    ));
    assert_eq!(
        store.open_document(&tenant(), &file.id).unwrap().revision,
        1
    );
    let other = TenantId::parse("b").unwrap();
    assert!(store.open_document(&other, &file.id).is_err());
    assert!(store.artifact_by_id(&other, &file.artifact.id).is_err());
    let mut req = request(file.artifact.id.as_str(), "foreign", "foreign");
    req.tenant = other;
    assert!(
        store
            .enqueue_native(
                req,
                NativeAdmission {
                    source: InputRef::Artifact(file.artifact.id),
                    target: None
                }
            )
            .is_err()
    );
}
#[test]
fn names_and_document_ids_are_strict_and_pages_do_not_repeat_rows() {
    for name in [
        "../file.docx",
        "/tmp/file.docx",
        "CON.docx",
        "file.doc",
        ".docx",
        "file.docx ",
        "file\u{202e}.docx",
    ] {
        assert!(DocumentName::parse(name).is_err(), "{name}");
    }
    assert!(DocumentId::parse("doc_../x").is_err());
    let f = Fixture::new();
    let store = f.store();
    create(&f, &store, "一.docx", "one", b"1");
    create(&f, &store, "二.docx", "two", b"2");
    let first = store.list_documents(&tenant(), None, 1).unwrap();
    let second = store
        .list_documents(&tenant(), Some(&first[0].id), 1)
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_ne!(first[0].id, second[0].id);
    assert!(
        store
            .list_documents(&tenant(), Some(&second[0].id), 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn authorized_content_digest_can_pin_a_saved_artifact_without_duplicating_cas_or_crossing_tenants()
{
    let f = Fixture::new();
    let store = f.store();
    let file = create(&f, &store, "content.docx", "create", b"content");
    let req = request(file.artifact.digest.as_str(), "by-digest", "read");
    store
        .enqueue_native(
            req,
            NativeAdmission {
                source: InputRef::Content(file.artifact.digest.clone()),
                target: None,
            },
        )
        .unwrap();
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.input_digest, file.artifact.digest);
    assert_eq!(
        store.job_input(&lease).unwrap().unwrap().artifact.id,
        file.artifact.id
    );
    let mut req = request(file.artifact.digest.as_str(), "foreign-digest", "read");
    req.tenant = TenantId::parse("other").unwrap();
    assert!(matches!(
        store.enqueue_native(
            req,
            NativeAdmission {
                source: InputRef::Content(file.artifact.digest),
                target: None
            }
        ),
        Err(Error::NotFound)
    ));
    store.fail(&lease, FailureCode::InvalidInput).unwrap();
}
