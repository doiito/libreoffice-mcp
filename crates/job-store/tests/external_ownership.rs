#![cfg(unix)]

#[path = "support/external_database.rs"]
mod external_database;

use lomcp_config::Database;
use lomcp_job_store::*;
use lomcp_workspace::{Digest, TenantId, Workspace};
use std::path::PathBuf;
use std::sync::Arc;

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

fn request() -> Submission {
    Submission {
        tenant: TenantId::parse("ownership-tenant").unwrap(),
        operation: Operation::Analyze,
        input_digest: Digest::of(b"input"),
        engine_revision: Digest::of(b"engine"),
        context: CanonicalJson::parse("{}").unwrap(),
        body: CanonicalJson::parse("{}").unwrap(),
        idempotency_key: None,
        reserve_bytes: 0,
        timeout_ms: 60_000,
    }
}

fn open(workspace: Arc<Workspace>, database: &Database) -> Result<JobStore, Error> {
    JobStore::open_with_database(
        workspace,
        StorePolicy::default(),
        Arc::new(FixedClock),
        database,
    )
}

fn scalar(connection: &ExternalDatabaseConnection, sql: &str) -> i64 {
    let statement = compile_statement(connection.backend(), sql, 0).unwrap();
    let result = connection.query(&statement, Vec::new(), 1).unwrap();
    let DatabaseValue::Integer(value) = result.rows[0][0] else {
        panic!("integer fixture result");
    };
    value
}

#[test]
#[ignore = "requires repository database_ownership_e2e.py orchestration"]
fn service_ownership_is_exclusive_bounded_and_fenced_after_connection_loss() {
    let (mut database, backend) = external_database::database();
    let parent = PathBuf::from(external_database::required(
        "LOMCP_TEST_DATABASE_WORKSPACE_PARENT",
    ));
    if std::env::var_os("LOMCP_OWNER_CHILD").is_some() {
        let workspace = Arc::new(
            Workspace::open(&parent.canonicalize().unwrap().join("foreign-process")).unwrap(),
        );
        assert!(matches!(
            open(workspace, &database),
            Err(Error::DatabaseStartup {
                stage: "deployment ownership",
                ..
            })
        ));
        println!("foreign-owner-rejected/v1");
        return;
    }
    match &mut database {
        Database::Postgresql(value) | Database::Mariadb(value) => value.max_connections = 3,
        Database::Sqlite {} => unreachable!(),
    }
    let root = parent.canonicalize().unwrap().join("workspace");
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let first = open(workspace.clone(), &database).unwrap();
    let job = first.enqueue(request()).unwrap();
    let lease = first.claim().unwrap().unwrap();
    let second = open(workspace.clone(), &database).unwrap();
    assert!(second.claim().unwrap().is_none());
    assert!(matches!(
        open(workspace.clone(), &database),
        Err(Error::DatabaseStartup {
            stage: "deployment ownership",
            ..
        })
    ));
    drop(second);
    let second = open(workspace.clone(), &database).unwrap();

    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "service_ownership_is_exclusive_bounded_and_fenced_after_connection_loss",
            "--nocapture",
        ])
        .env("LOMCP_OWNER_CHILD", "1")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "foreign process ownership fixture failed"
    );
    assert!(
        String::from_utf8(child.stdout)
            .unwrap()
            .contains("foreign-owner-rejected/v1")
    );
    first.heartbeat(&lease, Stage::Computing).unwrap();
    assert_eq!(
        first.status(&request().tenant, &job.id).unwrap().state,
        JobState::Running
    );

    let control = ExternalDatabaseConnection::connect(&database).unwrap();
    let pid = scalar(
        &control,
        match backend {
            DatabaseBackend::Postgresql => {
                "SELECT CAST(pid AS BIGINT) FROM pg_catalog.pg_locks WHERE locktype='advisory' AND granted AND database=(SELECT oid FROM pg_catalog.pg_database WHERE datname=pg_catalog.current_database()) AND classid=((pg_catalog.hashtextextended('lomcp-service:' || pg_catalog.current_database(),0)>>32)&4294967295)::oid AND objid=(pg_catalog.hashtextextended('lomcp-service:' || pg_catalog.current_database(),0)&4294967295)::oid AND objsubid=1"
            }
            DatabaseBackend::Mariadb => {
                "SELECT CAST(IS_USED_LOCK(CONCAT('lomcp-service:',LEFT(SHA2(DATABASE(),256),40))) AS SIGNED)"
            }
            DatabaseBackend::Sqlite => unreachable!(),
        },
    );
    assert!(pid > 0);
    if backend == DatabaseBackend::Postgresql {
        let terminate = compile_statement(
            backend,
            "SELECT pg_catalog.pg_terminate_backend(CAST(?1 AS INTEGER))",
            1,
        )
        .unwrap();
        let result = control.query(&terminate, vec![pid.into()], 1).unwrap();
        assert!(matches!(result.rows[0][0], DatabaseValue::Boolean(true)));
    } else {
        let terminate = compile_statement(backend, &format!("KILL CONNECTION {pid}"), 0).unwrap();
        control.execute(&terminate, Vec::new()).unwrap();
    }
    assert!(first.heartbeat(&lease, Stage::Computing).is_err());
    assert!(first.enqueue(request()).is_err());
    assert!(
        first
            .succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None)
            .is_err()
    );
    assert!(second.health().is_err());
    drop(second);
    drop(first);
    drop(workspace);

    let reopened_workspace = Arc::new(Workspace::open(&root).unwrap());
    let reopened = open(reopened_workspace, &database).unwrap();
    assert_eq!(
        reopened.status(&request().tenant, &job.id).unwrap().state,
        JobState::Queued
    );
    let replacement = reopened.claim().unwrap().unwrap();
    assert_eq!(replacement.id(), &job.id);
    assert_eq!(replacement.attempt(), 2);
    assert!(matches!(
        reopened.succeed(&lease, &CanonicalJson::parse("{}").unwrap(), None),
        Err(Error::StaleLease)
    ));
    reopened
        .succeed(&replacement, &CanonicalJson::parse("{}").unwrap(), None)
        .unwrap();
    assert_eq!(
        reopened.status(&request().tenant, &job.id).unwrap().state,
        JobState::Succeeded
    );
}
