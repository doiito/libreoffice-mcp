#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
use rusqlite::Connection;
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    workspace: Arc<Workspace>,
    store: JobStore,
    input: Digest,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace =
            Arc::new(Workspace::open(&temp.path().canonicalize().unwrap().join("work")).unwrap());
        let input = workspace
            .tenant(&tenant())
            .unwrap()
            .put_cas(b"immutable template", 1024)
            .unwrap();
        let store = JobStore::open(
            workspace.clone(),
            StorePolicy::default(),
            Arc::new(TestClock(AtomicI64::new(1_728_000_000_000))),
        )
        .unwrap();
        store
            .register_template(
                &tenant(),
                &InboxName::parse("preview.docx").unwrap(),
                &input,
                b"immutable template".len(),
            )
            .unwrap();
        Self {
            _temp: temp,
            workspace,
            store,
            input,
        }
    }

    fn submission(&self, key: Option<&str>) -> Submission {
        Submission {
            tenant: tenant(),
            operation: Operation::Fill,
            input_digest: self.input.clone(),
            engine_revision: Digest::of(b"engine"),
            context: CanonicalJson::parse("{\"schema\":\"suggestion-preview/v1\"}").unwrap(),
            body: CanonicalJson::parse("{\"private\":true}").unwrap(),
            idempotency_key: key.map(str::to_owned),
            reserve_bytes: 0,
            timeout_ms: 300_000,
        }
    }

    fn request(hints: &str) -> PrivateSuggestionRequest {
        PrivateSuggestionRequest::from_semantic_json(
            serde_json::json!({
                "schema":"suggestion-preview-request/v1",
                "input":{
                    "opt_in":true,
                    "tag_whitelist":["customer"],
                    "hints":hints,
                    "priorities":{"customer":"high"}
                },
                "options":{}
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap()
    }

    fn enqueue(
        &self,
        key: Option<&str>,
        request: PrivateSuggestionRequest,
        policy: PrivateAuditPolicy,
    ) -> Result<Enqueued, Error> {
        self.store.enqueue_suggestion_preview(
            self.submission(key),
            NativeAdmission {
                source: InputRef::Cas(self.input.clone()),
                target: None,
            },
            request,
            policy,
        )
    }

    fn db(&self) -> Connection {
        Connection::open(self.workspace.database_path()).unwrap()
    }
}

fn tenant() -> TenantId {
    TenantId::parse("tenant-preview").unwrap()
}

#[test]
fn request_is_private_lease_bound_and_tamper_evident() {
    let f = Fixture::new();
    let expected = Fixture::request("private customer context");
    let digest = expected.request_digest().clone();
    let job = f.enqueue(None, expected, Default::default()).unwrap();
    let lease = f.store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &job.id);
    let loaded = f.store.private_suggestion_input(&lease).unwrap().unwrap();
    assert_eq!(loaded.request_digest(), &digest);
    let body: serde_json::Value = serde_json::from_slice(loaded.semantic_json()).unwrap();
    assert_eq!(body["input"]["hints"], "private customer context");

    f.db()
        .execute(
            "UPDATE llm_private_preview_requests SET request_body=zeroblob(length(request_body)) WHERE job_id=?1",
            [job.id.as_str()],
        )
        .unwrap();
    assert!(matches!(
        f.store.private_suggestion_input(&lease),
        Err(Error::Corrupt)
    ));
}

#[test]
fn idempotency_binds_private_request_and_never_places_it_in_public_audit() {
    let f = Fixture::new();
    let first = f
        .enqueue(
            Some("preview-key"),
            Fixture::request("secret-a"),
            Default::default(),
        )
        .unwrap();
    let replay = f
        .enqueue(
            Some("preview-key"),
            Fixture::request("secret-a"),
            Default::default(),
        )
        .unwrap();
    assert_eq!(first.id, replay.id);
    assert!(replay.reused);
    assert!(matches!(
        f.enqueue(
            Some("preview-key"),
            Fixture::request("secret-b"),
            Default::default()
        ),
        Err(Error::IdempotencyConflict)
    ));
    let leaked: i64 = f
        .db()
        .query_row(
            "SELECT COUNT(*) FROM audit WHERE payload LIKE '%secret-a%' OR payload LIKE '%secret-b%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0);
}

#[test]
fn private_request_obeys_audit_capacity() {
    let f = Fixture::new();
    let policy = PrivateAuditPolicy {
        global_bytes: 1,
        tenant_bytes: 1,
        job_bytes: 1,
        ..Default::default()
    };
    assert!(matches!(
        f.enqueue(None, Fixture::request("secret"), policy),
        Err(Error::Capacity)
    ));
    assert_eq!(f.store.list_jobs(&tenant(), None, 100).unwrap().len(), 0);
}

#[test]
fn malformed_semantic_request_is_rejected_before_storage() {
    assert!(matches!(
        PrivateSuggestionRequest::from_semantic_json(
            br#"{"schema":"suggestion-preview-request/v1","input":[],"options":{}}"#
        ),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        PrivateSuggestionRequest::from_semantic_json(
            br#"{"schema":"suggestion-preview-request/v0","input":{},"options":{}}"#
        ),
        Err(Error::Invalid(_))
    ));
}
