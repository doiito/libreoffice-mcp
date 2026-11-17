#![cfg(unix)]

//! Real production JobStore state-machine contract for one isolated external
//! database supplied by the repository-owned orchestrator. Ignored by default.

use lomcp_config::{Database, DatabaseTls, ExternalDatabase};
use lomcp_job_store::{
    CanonicalJson, Clock, DatabaseBackend, DatabaseValue, Error, ExternalDatabaseConnection,
    InputRef, JobState, JobStore, NativeAdmission, Operation, Stage, StorePolicy, Submission,
    compile_statement,
};
use lomcp_workspace::{Digest, InboxName, TenantId, Workspace};
use std::path::PathBuf;
use std::sync::Arc;

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

fn required(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing orchestrator variable {name}"))
}

fn database() -> (Database, DatabaseBackend) {
    let external = ExternalDatabase {
        host: required("LOMCP_TEST_DATABASE_HOST"),
        port: required("LOMCP_TEST_DATABASE_PORT").parse().unwrap(),
        database: required("LOMCP_TEST_DATABASE_NAME"),
        credentials_file: PathBuf::from(required("LOMCP_TEST_DATABASE_CREDENTIALS")),
        tls: DatabaseTls::Disable,
        ca_file: None,
        allow_insecure_loopback: true,
        connect_timeout_secs: 5,
        statement_timeout_secs: 10,
        max_connections: 16,
    };
    match required("LOMCP_TEST_DATABASE_BACKEND").as_str() {
        "postgresql" => (Database::Postgresql(external), DatabaseBackend::Postgresql),
        "mariadb" => (Database::Mariadb(external), DatabaseBackend::Mariadb),
        _ => panic!("unreviewed orchestrator backend"),
    }
}

fn policy() -> StorePolicy {
    StorePolicy {
        max_active_jobs: 8,
        max_tenant_active_jobs: 4,
        max_storage_bytes: 10 * 1024 * 1024,
        max_tenant_storage_bytes: 5 * 1024 * 1024,
        lease_ms: 30_000,
        dedupe_ttl_ms: 86_400_000,
        result_ttl_ms: 86_400_000,
        artifact_ttl_ms: 86_400_000,
        audit_ttl_ms: 172_800_000,
        max_attempts: 2,
    }
}

fn submission() -> Submission {
    Submission {
        tenant: TenantId::parse("tenant-database").unwrap(),
        operation: Operation::Analyze,
        input_digest: Digest::of(b"external-job-store-input"),
        engine_revision: Digest::of(b"external-job-store-engine"),
        context: CanonicalJson::parse(r#"{"policy":"strict","语言":"中文"}"#).unwrap(),
        body: CanonicalJson::parse(r#"{"amount":9007199254740993.005}"#).unwrap(),
        idempotency_key: Some("external-job-store-key".into()),
        reserve_bytes: 4096,
        timeout_ms: 30_000,
    }
}

#[test]
#[ignore = "requires repository database_backends_e2e.py orchestration"]
fn complete_job_store_uses_external_authority_and_attests_schema() {
    let (database, backend) = database();
    let parent = PathBuf::from(required("LOMCP_TEST_DATABASE_WORKSPACE_PARENT"));
    let root = parent.canonicalize().unwrap().join("workspace");
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);
    let transport = ExternalDatabaseConnection::connect(&database).unwrap();
    assert_eq!(transport.health().unwrap().backend, backend);
    drop(transport);
    let store = JobStore::open_with_database(
        workspace.clone(),
        policy(),
        clock.clone(),
        &database,
    )
    .unwrap_or_else(|error| {
        let connection = ExternalDatabaseConnection::connect(&database).unwrap();
        let query = compile_statement(
            backend,
            "SELECT schema_version,source_sha256,physical_sha256,state,migration_step FROM lomcp_schema WHERE singleton=1",
            0,
        )
        .unwrap();
        let result = connection.query(&query, Vec::new(), 1);
        let kinds = result.ok().map(|result| {
            result.rows.into_iter().map(|row| {
                row.into_iter().map(|value| match value {
                    DatabaseValue::Null(kind) => format!("null:{kind:?}"),
                    DatabaseValue::Integer(_) => "integer".into(),
                    DatabaseValue::Boolean(_) => "boolean".into(),
                    DatabaseValue::Text(_) => "text".into(),
                    DatabaseValue::Bytes(_) => "bytes".into(),
                    DatabaseValue::Real(_) => "real".into(),
                }).collect::<Vec<_>>()
            }).collect::<Vec<_>>()
        });
        panic!("external store startup failed: {error:?}; redacted ledger kinds={kinds:?}")
    });
    let health = store.health().unwrap();
    assert_eq!(health.backend, database.backend());
    assert_eq!(health.schema_version, 10);
    assert!(health.foreign_keys && health.quick_check_ok);
    assert!(!health.wal && !health.full_sync);

    let tenant = &submission().tenant;
    let alias = InboxName::parse("external-template.docx").unwrap();
    let template_bytes = b"external-template-bytes";
    let template_digest = store
        .import_template(tenant, &alias, template_bytes, 1024)
        .unwrap_or_else(|error| panic!("external template import failed: {error:?}"));
    assert_eq!(template_digest, Digest::of(template_bytes));
    assert_eq!(
        store.resolve_template(tenant, &alias).unwrap(),
        template_digest
    );

    assert!(store.peek_native(&submission()).unwrap().is_none());
    let first = store
        .enqueue_native(
            submission(),
            NativeAdmission {
                source: InputRef::Cas(template_digest.clone()),
                target: None,
            },
        )
        .unwrap();
    let replay = store.peek_native(&submission()).unwrap().unwrap();
    assert!(replay.reused);
    assert_eq!(first.id, replay.id);
    let lease = store.claim().unwrap().unwrap();
    assert_eq!(lease.id(), &first.id);
    store.heartbeat(&lease, Stage::Computing).unwrap();
    store
        .succeed(
            &lease,
            &CanonicalJson::parse(r#"{"ok":true,"结果":"完成"}"#).unwrap(),
            None,
        )
        .unwrap();
    let view = store.get(&submission().tenant, &first.id).unwrap();
    assert_eq!(view.state, JobState::Succeeded);
    assert_eq!(
        view.result.unwrap().as_str(),
        r#"{"ok":true,"结果":"完成"}"#
    );
    assert!(
        store
            .audit_page(&submission().tenant, &first.id, 0, 100)
            .unwrap()
            .iter()
            .any(|event| event.event == "succeeded")
    );

    drop(store);
    let reopened =
        JobStore::open_with_database(workspace.clone(), policy(), clock, &database).unwrap();
    assert_eq!(
        reopened.get(&submission().tenant, &first.id).unwrap().state,
        JobState::Succeeded
    );
    let mut changed = policy();
    changed.max_active_jobs += 1;
    assert!(matches!(
        JobStore::open_with_database(workspace.clone(), changed, Arc::new(FixedClock), &database),
        Err(Error::PolicyMismatch)
    ));
    let foreign_root = parent.canonicalize().unwrap().join("foreign-workspace");
    drop(reopened);
    let foreign_workspace = Arc::new(Workspace::open(&foreign_root).unwrap());
    assert!(matches!(
        JobStore::open_with_database(foreign_workspace, policy(), Arc::new(FixedClock), &database),
        Err(Error::DatabaseStartup {
            stage: "schema",
            ..
        })
    ));

    let reopened =
        JobStore::open_with_database(workspace, policy(), Arc::new(FixedClock), &database).unwrap();

    let connection = ExternalDatabaseConnection::connect(&database).unwrap();
    let statement = compile_statement(
        backend,
        "ALTER TABLE store_config ADD COLUMN unexpected INTEGER",
        0,
    )
    .unwrap();
    connection.execute(&statement, Vec::new()).unwrap();
    assert!(reopened.health().is_err());
}
