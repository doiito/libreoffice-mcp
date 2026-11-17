#![cfg(unix)]
use lomcp_job_store::*;
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
use rusqlite::{Connection, params};
use std::sync::{Arc, Barrier};

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_700_000_000_100
    }
}
struct Legacy {
    _temp: tempfile::TempDir,
    workspace: Arc<Workspace>,
    tenant: TenantId,
    queued: JobId,
    succeeded: JobId,
    artifact: lomcp_workspace::ArtifactId,
    digest: Digest,
}
impl Legacy {
    fn new() -> Self {
        Self::at_version(1)
    }
    fn at_version(version: i64) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace = Arc::new(
            Workspace::open(&temp.path().canonicalize().unwrap().join("workspace")).unwrap(),
        );
        let tenant = TenantId::parse("tenant-a").unwrap();
        let files = workspace.tenant(&tenant).unwrap();
        let digest = files.put_cas(b"legacy template", 1024).unwrap();
        let artifact = files.publish_artifact(b"legacy artifact", 1024).unwrap();
        let queued = JobId::parse(format!("job_{}", ulid::Ulid::generate())).unwrap();
        let succeeded = JobId::parse(format!("job_{}", ulid::Ulid::generate())).unwrap();
        let db = Connection::open(workspace.database_path()).unwrap();
        db.execute_batch(if version == 1 {
            include_str!("../src/schema_v1.sql")
        } else if version == 2 {
            include_str!("../src/schema_v2.sql")
        } else if version == 3 {
            include_str!("../src/schema_v3.sql")
        } else if version == 4 {
            include_str!("../src/schema_v4.sql")
        } else if version >= 6 {
            include_str!("../src/schema.sql")
        } else {
            include_str!("../src/schema_v5.sql")
        })
        .unwrap();
        if version >= 7 {
            db.execute_batch(include_str!("../sql/adapters/sqlite/private_audit_v7.sql"))
                .unwrap();
        }
        if version >= 8 {
            db.execute_batch(include_str!(
                "../sql/adapters/sqlite/private_receipt_v8.sql"
            ))
            .unwrap();
        }
        db.pragma_update(None, "application_id", 0x4c4f4d43)
            .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        db.execute(
            "INSERT INTO store_config VALUES(1,?1)",
            [serde_json::to_string(&StorePolicy::default()).unwrap()],
        )
        .unwrap();
        let hash = Digest::of(b"legacy hash");
        for (id, state, attempt, reserved, finished) in [
            (&queued, "queued", 0, 17, None),
            (&succeeded, "succeeded", 1, 0, Some(1_700_000_000_001i64)),
        ] {
            db.execute("INSERT INTO jobs(id,tenant,operation,input_digest,engine_revision,request_hash,context,body,state,created_at,updated_at,available_at,attempt,timeout_ms,reserved_bytes,stage,result,finished_at,result_expires_at)
                VALUES(?1,?2,'fill',?3,?4,?4,'{}','{}',?5,1700000000000,1700000000001,1700000000000,?6,1000,?7,?5,?8,?9,?10)",
                params![id.as_str(),tenant.as_str(),digest.as_str(),hash.as_str(),state,attempt,reserved,finished.map(|_|"{\"legacy\":true}"),finished,finished.map(|t|t+86_400_000)]).unwrap();
            db.execute(
                "INSERT INTO audit VALUES(1,?1,?2,'legacy_event',NULL,1700000000000)",
                params![tenant.as_str(), id.as_str()],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO dedupe VALUES(?1,'legacy-key',?2,?3,1700086400000)",
            params![tenant.as_str(), hash.as_str(), succeeded.as_str()],
        )
        .unwrap();
        db.execute("INSERT INTO attempts VALUES(?1,1,'legacy-token','legacy-owner',1700000000000,1700000000001,'succeeded')",[succeeded.as_str()]).unwrap();
        db.execute(
            "INSERT INTO artifacts(id,tenant,job_id,digest,size,created_at,expires_at) VALUES(?1,?2,?3,?4,15,1700000000001,1700604800001)",
            params![
                artifact.id().as_str(),
                tenant.as_str(),
                succeeded.as_str(),
                artifact.digest().as_str()
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO cas_objects VALUES(?1,?2,15,1700000000000)",
            params![tenant.as_str(), digest.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO template_aliases VALUES(?1,'legacy.docx',?2,1700000000000)",
            params![tenant.as_str(), digest.as_str()],
        )
        .unwrap();
        Self {
            _temp: temp,
            workspace,
            tenant,
            queued,
            succeeded,
            artifact: artifact.id().clone(),
            digest,
        }
    }
    fn open(&self) -> Result<JobStore, Error> {
        JobStore::open(
            self.workspace.clone(),
            StorePolicy::default(),
            Arc::new(FixedClock),
        )
    }
    fn db(&self) -> Connection {
        Connection::open(self.workspace.database_path()).unwrap()
    }
    fn version(&self) -> i64 {
        self.db()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn populated_v7_private_prompt_migrates_without_inventing_receipt_checks() {
    let old = Legacy::at_version(7);
    old.db()
        .execute(
            "INSERT INTO llm_private_sessions VALUES(?1,?2,?3,1,1800000000000)",
            params![
                old.queued.as_str(),
                old.tenant.as_str(),
                Digest::of(b"execution").as_str()
            ],
        )
        .unwrap();
    old.db().execute("INSERT INTO llm_private_blobs VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,NULL,'unobserved','missing','not_sent',NULL,'reserved','reserved',430080,4098,1,1)",
        params![format!("rcp_{}",ulid::Ulid::generate()),old.tenant.as_str(),old.queued.as_str(),format!("llm_{}",ulid::Ulid::generate()),
            Digest::of(b"request").as_str(),Digest::of(b"{}").as_str(),b"{}".as_slice()]).unwrap();
    let store = old.open().unwrap();
    assert_eq!(store.health().unwrap().schema_version, 10);
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM llm_private_blobs", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM llm_private_blob_checks", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(store);
    assert!(old.open().is_ok());
}

#[test]
fn v7_unknown_recorded_response_refuses_upgrade_without_partial_ddl_or_version() {
    let old = Legacy::at_version(7);
    let db = old.db();
    db.execute("INSERT INTO llm_private_blobs VALUES(?1,?2,?3,?4,?5,?6,?7,?8,NULL,'http_json','complete',NULL,200,'protocol','recorded',0,4100,1,1)",
        params![format!("rcp_{}",ulid::Ulid::generate()),old.tenant.as_str(),old.queued.as_str(),format!("llm_{}",ulid::Ulid::generate()),
            Digest::of(b"request").as_str(),Digest::of(b"{}").as_str(),b"{}".as_slice(),b"{}".as_slice()]).unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 7);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='llm_private_blob_checks'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT response_body FROM llm_private_blobs", [], |r| r
            .get::<_, Vec<u8>>(0))
            .unwrap(),
        b"{}"
    );
}

#[test]
fn migrates_populated_v1_and_preserves_jobs_artifacts_aliases_dedupe_and_audit() {
    let old = Legacy::new();
    assert_eq!(old.version(), 1);
    let store = old.open().unwrap();
    let health = store.health().unwrap();
    assert_eq!(health.schema_version, 10);
    assert!(health.foreign_keys && health.quick_check_ok);
    let completed = store.get(&old.tenant, &old.succeeded).unwrap();
    assert_eq!(completed.state, JobState::Succeeded);
    assert_eq!(completed.result.unwrap().as_str(), "{\"legacy\":true}");
    assert_eq!(
        store.artifact(&old.tenant, &old.succeeded).unwrap().id,
        old.artifact
    );
    assert_eq!(
        store
            .artifact(&old.tenant, &old.succeeded)
            .unwrap()
            .media_type,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(
        store
            .resolve_template(&old.tenant, &InboxName::parse("legacy.docx").unwrap())
            .unwrap(),
        old.digest
    );
    assert_eq!(
        store.audit_page(&old.tenant, &old.queued, 0, 10).unwrap()[0].event,
        "legacy_event"
    );
    let db = old.db();
    let linked: String = db
        .query_row(
            "SELECT job_id FROM dedupe WHERE key='legacy-key'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(linked, old.succeeded.as_str());
    assert_eq!(
        db.query_row(
            "SELECT outcome FROM attempts WHERE token='legacy-token'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "succeeded"
    );
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &old.queued);
    store
        .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None)
        .unwrap();
    let request = Submission {
        tenant: old.tenant.clone(),
        operation: Operation::Document,
        input_digest: old.digest.clone(),
        engine_revision: Digest::of(b"new engine"),
        context: CanonicalJson::parse("{}").unwrap(),
        body: CanonicalJson::parse("{\"op\":\"info\"}").unwrap(),
        idempotency_key: None,
        reserve_bytes: 0,
        timeout_ms: 1000,
    };
    let new = store.enqueue(request).unwrap();
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &new.id);
    assert_eq!(lease.operation, Operation::Document);
}

#[test]
fn failed_migrations_leave_legacy_schema_and_rows_intact() {
    for kind in ["custom-index", "foreign-key", "future-version"] {
        let old = Legacy::new();
        let db = old.db();
        match kind {
            "custom-index" => db
                .execute_batch("CREATE INDEX unexpected_custom_index ON jobs(stage)")
                .unwrap(),
            "foreign-key" => {
                db.pragma_update(None, "foreign_keys", false).unwrap();
                db.execute("UPDATE dedupe SET job_id='missing-job'", [])
                    .unwrap();
            }
            "future-version" => db.pragma_update(None, "user_version", 99).unwrap(),
            _ => unreachable!(),
        }
        assert!(matches!(old.open(), Err(Error::Corrupt)), "{kind}");
        assert_eq!(old.version(), if kind == "future-version" { 99 } else { 1 });
        assert_eq!(
            db.query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        let sql: String = db
            .query_row("SELECT sql FROM sqlite_schema WHERE name='jobs'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!sql.contains("'document'"));
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='jobs_v2'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}

#[test]
fn policy_mismatch_does_not_migrate_or_rewrite_the_old_store() {
    let old = Legacy::new();
    let policy = StorePolicy {
        max_active_jobs: 2048,
        ..Default::default()
    };
    assert!(matches!(
        JobStore::open(old.workspace.clone(), policy, Arc::new(FixedClock)),
        Err(Error::PolicyMismatch)
    ));
    assert_eq!(old.version(), 1);
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn concurrent_open_serializes_migration_without_losing_or_reclaiming_jobs() {
    let old = Legacy::new();
    let barrier = Arc::new(Barrier::new(2));
    let mut threads = Vec::new();
    for _ in 0..2 {
        let workspace = old.workspace.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            JobStore::open(workspace, StorePolicy::default(), Arc::new(FixedClock)).unwrap()
        }));
    }
    let stores: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(old.version(), 10);
    let first = stores[0].claim().unwrap().unwrap();
    assert_eq!(first.id(), &old.queued);
    assert!(stores[1].claim().unwrap().is_none());
}

#[test]
fn migrates_populated_v2_document_jobs_and_media_types_without_changing_existing_rows() {
    let old = Legacy::at_version(2);
    old.db()
        .execute(
            "UPDATE jobs SET operation='document' WHERE id=?1",
            [old.succeeded.as_str()],
        )
        .unwrap();
    old.db()
        .execute(
            "UPDATE artifacts SET media_type='application/x-ndjson' WHERE id=?1",
            [old.artifact.as_str()],
        )
        .unwrap();
    let store = old.open().unwrap();
    assert_eq!(store.health().unwrap().schema_version, 10);
    assert_eq!(
        store.get(&old.tenant, &old.succeeded).unwrap().operation,
        Operation::Document
    );
    assert_eq!(
        store
            .artifact(&old.tenant, &old.succeeded)
            .unwrap()
            .media_type,
        "application/x-ndjson"
    );
    assert!(
        store
            .list_documents(&old.tenant, None, 100)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .resolve_template(&old.tenant, &InboxName::parse("legacy.docx").unwrap())
            .unwrap(),
        old.digest
    );
    assert!(
        old.db()
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query([])
            .unwrap()
            .next()
            .unwrap()
            .is_none()
    );
    drop(store);
    assert!(old.open().is_ok());
}

#[test]
fn v2_unknown_schema_and_current_schema_drift_are_rejected_without_losing_data() {
    let old = Legacy::at_version(2);
    old.db()
        .execute_batch("CREATE INDEX custom_v2 ON jobs(stage)")
        .unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 2);
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    let old = Legacy::at_version(2);
    drop(old.open().unwrap());
    old.db()
        .execute_batch("CREATE INDEX custom_v3 ON documents(name)")
        .unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 10);
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn frozen_v2_schema_matches_the_previous_published_database_contract() {
    assert_eq!(
        Digest::of(include_bytes!("../src/schema_v5.sql")).as_str(),
        "f1260ff0320ef1969867d55997844e202ac77332e56321f6b48f223aec72aa7e"
    );
    assert_eq!(
        Digest::of(include_bytes!("../src/schema_v4.sql")).as_str(),
        "52608b6acce21d17feaa28e14c0ac03f9f5d81ca0fa0020608fd5a06821ad263"
    );
    assert_eq!(
        Digest::of(include_bytes!("../src/schema_v2.sql")).as_str(),
        "5054df2af6bfe14b3586e785d6fb0dbd311864dd2d5edd39d3b99e969a9c026e"
    );
}

#[test]
fn populated_v5_migration_preserves_objects_and_rejects_unknown_legacy_structure() {
    let old = Legacy::at_version(5);
    let store = old.open().unwrap();
    assert_eq!(store.health().unwrap().schema_version, 10);
    assert_eq!(
        store.artifact(&old.tenant, &old.succeeded).unwrap().digest,
        old.db()
            .query_row(
                "SELECT digest FROM artifacts WHERE id=?1",
                [old.artifact.as_str()],
                |r| r.get::<_, String>(0)
            )
            .map(Digest::parse)
            .unwrap()
            .unwrap()
    );
    assert_eq!(
        store
            .resolve_template(&old.tenant, &InboxName::parse("legacy.docx").unwrap())
            .unwrap(),
        old.digest
    );
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM llm_calls", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let lease = store.claim().unwrap().unwrap();
    assert!(
        store
            .reserve_suggestion_call(
                &lease,
                SuggestionBudgetPolicy::default(),
                SuggestionCallRequest {
                    execution_digest: Digest::of(b"execution"),
                    request_digest: Digest::of(b"request"),
                    batch: 0,
                    attempt: 1,
                    reserved_tokens: 1,
                }
            )
            .is_ok()
    );
    drop(store);
    assert!(old.open().is_ok());
    let drift = Legacy::at_version(5);
    drift
        .db()
        .execute_batch("CREATE INDEX unknown_v5 ON jobs(stage)")
        .unwrap();
    assert!(matches!(drift.open(), Err(Error::Corrupt)));
    assert_eq!(drift.version(), 5);
    assert_eq!(
        drift
            .db()
            .query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(drift.db().prepare("SELECT * FROM llm_calls").is_err());
}

#[test]
fn v5_foreign_key_violation_rolls_back_all_v6_ddl_and_version() {
    let old = Legacy::at_version(5);
    let db = old.db();
    // Deliberately construct an invalid legacy database. Normal connections
    // correctly enforce the FK and must not be used to manufacture this case.
    db.pragma_update(None, "foreign_keys", false).unwrap();
    db.execute(
        "INSERT INTO template_aliases VALUES('other-tenant','invalid.docx',?1,0)",
        [old.digest.as_str()],
    )
    .unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 5);
    assert!(old.db().prepare("SELECT * FROM llm_calls").is_err());
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn startup_waits_for_a_legacy_reader_before_enabling_wal() {
    let old = Legacy::at_version(5);
    let reader = old.db();
    reader.execute_batch("BEGIN; SELECT id FROM jobs;").unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let workspace = old.workspace.clone();
        let opener = scope.spawn(move || {
            let result = JobStore::open(workspace, StorePolicy::default(), Arc::new(FixedClock));
            sender.send(()).unwrap();
            result
        });
        let finished_while_locked = receiver
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_ok();
        reader.execute_batch("COMMIT").unwrap();
        let result = opener.join().unwrap();
        assert!(
            !finished_while_locked,
            "startup must wait for the reader instead of failing WAL promotion immediately"
        );
        assert!(
            result.is_ok(),
            "{}",
            result
                .err()
                .map_or_else(String::new, |error| format!("{error:?}"))
        );
    });
    assert_eq!(old.version(), 10);
}

#[test]
fn startup_locked_wal_transition_obeys_the_callers_io_deadline() {
    let old = Legacy::at_version(5);
    let reader = old.db();
    reader.execute_batch("BEGIN; SELECT id FROM jobs;").unwrap();
    let budget = lomcp_workspace::IoBudget::new(std::time::Duration::from_millis(50));
    let started = std::time::Instant::now();
    let result = JobStore::open_with_budget(
        old.workspace.clone(),
        StorePolicy::default(),
        Arc::new(FixedClock),
        &budget,
    );
    reader.execute_batch("COMMIT").unwrap();
    assert!(matches!(
        result,
        Err(Error::Workspace(lomcp_workspace::Error::StorageUnavailable))
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(old.version(), 5);
    assert!(old.db().prepare("SELECT * FROM llm_calls").is_err());
}

#[test]
fn startup_locked_wal_transition_obeys_cancellation() {
    let old = Legacy::at_version(5);
    let reader = old.db();
    reader.execute_batch("BEGIN; SELECT id FROM jobs;").unwrap();
    let budget = lomcp_workspace::IoBudget::new(std::time::Duration::from_secs(5));
    let started = std::time::Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            budget.cancel();
        });
        let result = JobStore::open_with_budget(
            old.workspace.clone(),
            StorePolicy::default(),
            Arc::new(FixedClock),
            &budget,
        );
        assert!(matches!(
            result,
            Err(Error::Workspace(lomcp_workspace::Error::StorageUnavailable))
        ));
    });
    reader.execute_batch("COMMIT").unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(old.version(), 5);
}

#[test]
fn v4_saved_file_upgrades_without_rebinding_the_local_backend() {
    let old = Legacy::at_version(4);
    let id = format!("doc_{}", ulid::Ulid::generate());
    old.db().execute("INSERT INTO documents VALUES(?1,?2,'Common.docx','common.docx',?3,9,1700000000000,1700000000001)",params![id,old.tenant.as_str(),old.artifact.as_str()]).unwrap();
    let store = old.open().unwrap();
    assert_eq!(store.health().unwrap().schema_version, 10);
    assert_eq!(
        store
            .open_document(
                &old.tenant,
                &lomcp_workspace::DocumentId::parse(id).unwrap()
            )
            .unwrap()
            .revision,
        9
    );
    assert_eq!(
        old.db()
            .query_row("SELECT count(*) FROM object_fences", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(store);
    assert!(old.open().is_ok());
}

#[test]
fn migrates_populated_v3_preserving_saved_file_revision_and_active_source_pin() {
    let old = Legacy::at_version(3);
    let id = format!("doc_{}", ulid::Ulid::generate());
    let db = old.db();
    db.execute("INSERT INTO documents VALUES(?1,?2,'Common.docx','common.docx',?3,12,1700000000000,1700000000001)",params![id,old.tenant.as_str(),old.artifact.as_str()]).unwrap();
    db.execute(
        "INSERT INTO native_intents VALUES(?1,?2,'document')",
        params![old.queued.as_str(), old.digest.as_str()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO job_inputs VALUES(?1,?2,?3,?4,12)",
        params![
            old.queued.as_str(),
            old.tenant.as_str(),
            old.artifact.as_str(),
            id
        ],
    )
    .unwrap();
    let store = old.open().unwrap();
    assert_eq!(store.health().unwrap().schema_version, 10);
    let saved = store
        .open_document(
            &old.tenant,
            &lomcp_workspace::DocumentId::parse(id).unwrap(),
        )
        .unwrap();
    assert_eq!(saved.revision, 12);
    assert_eq!(saved.artifact.id, old.artifact);
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(store.job_input(&lease).unwrap().unwrap().revision, Some(12));
    assert_eq!(
        old.db()
            .query_row("SELECT backend FROM storage_identity", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "local"
    );
    drop(store);
    assert!(old.open().is_ok());
}

#[test]
fn v6_private_audit_migration_preserves_old_rows_and_reopens_exact_schema() {
    let old = Legacy::at_version(6);
    let store = old.open().unwrap();
    assert_eq!(store.health().unwrap().schema_version, 10);
    assert_eq!(
        store.artifact(&old.tenant, &old.succeeded).unwrap().id,
        old.artifact
    );
    let db = old.db();
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'llm_private_*'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 9);
    let strict_tables: i64 = db
        .query_row(
            "SELECT count(*) FROM pragma_table_list WHERE name GLOB 'llm_private_*' AND strict=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(strict_tables, 9);
    drop(store);
    assert!(old.open().is_ok());
    db.execute_batch("CREATE INDEX unexpected_private_index ON llm_private_blobs(outcome)")
        .unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 10);
}

#[test]
fn v6_foreign_key_failure_rolls_back_private_ddl_and_version_then_can_retry() {
    let old = Legacy::at_version(6);
    let db = old.db();
    db.pragma_update(None, "foreign_keys", false).unwrap();
    db.execute("UPDATE dedupe SET job_id='missing-job'", [])
        .unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 6);
    assert!(db.prepare("SELECT * FROM llm_private_blobs").is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM jobs", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        2
    );
    db.execute("UPDATE dedupe SET job_id=?1", [old.succeeded.as_str()])
        .unwrap();
    assert!(old.open().is_ok());
    assert_eq!(old.version(), 10);
}

#[test]
fn v6_custom_structure_is_rejected_before_private_tables_are_added() {
    let old = Legacy::at_version(6);
    old.db()
        .execute_batch("CREATE INDEX unexpected_v6_index ON jobs(stage)")
        .unwrap();
    assert!(matches!(old.open(), Err(Error::Corrupt)));
    assert_eq!(old.version(), 6);
    assert!(old.db().prepare("SELECT * FROM llm_private_blobs").is_err());
}

#[test]
fn initialization_gate_deadline_expires_before_opening_or_migrating_sqlite() {
    let old = Legacy::at_version(6);
    let held = old
        .workspace
        .lock_metadata_initialization_with_budget(&lomcp_workspace::IoBudget::new(
            std::time::Duration::from_secs(5),
        ))
        .unwrap();
    let budget = lomcp_workspace::IoBudget::new(std::time::Duration::from_millis(50));
    let started = std::time::Instant::now();
    assert!(matches!(
        JobStore::open_with_budget(
            old.workspace.clone(),
            StorePolicy::default(),
            Arc::new(FixedClock),
            &budget,
        ),
        Err(Error::Workspace(lomcp_workspace::Error::StorageUnavailable))
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(old.version(), 6);
    assert!(old.db().prepare("SELECT * FROM llm_private_blobs").is_err());
    drop(held);
    assert!(old.open().is_ok());
}

#[test]
fn initialization_gate_wait_obeys_both_caller_and_workspace_cancellation() {
    for cancel_workspace in [false, true] {
        let old = Legacy::at_version(6);
        let held = old
            .workspace
            .lock_metadata_initialization_with_budget(&lomcp_workspace::IoBudget::new(
                std::time::Duration::from_secs(5),
            ))
            .unwrap();
        let budget = lomcp_workspace::IoBudget::new(std::time::Duration::from_secs(5));
        let started = std::time::Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                if cancel_workspace {
                    old.workspace.cancel_io();
                } else {
                    budget.cancel();
                }
            });
            assert!(matches!(
                JobStore::open_with_budget(
                    old.workspace.clone(),
                    StorePolicy::default(),
                    Arc::new(FixedClock),
                    &budget,
                ),
                Err(Error::Workspace(lomcp_workspace::Error::StorageUnavailable))
            ));
        });
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(old.version(), 6);
        drop(held);
    }
}

#[test]
fn initialization_gate_is_per_workspace_and_independent_of_imports() {
    let old = Legacy::at_version(6);
    let held = old
        .workspace
        .lock_metadata_initialization_with_budget(&lomcp_workspace::IoBudget::new(
            std::time::Duration::from_secs(5),
        ))
        .unwrap();
    let _imports = old
        .workspace
        .lock_imports_with_budget(&lomcp_workspace::IoBudget::new(
            std::time::Duration::from_secs(5),
        ))
        .unwrap();
    let other = Legacy::at_version(6);
    assert!(other.open().is_ok());
    assert_eq!(old.version(), 6);
    drop(held);
}
