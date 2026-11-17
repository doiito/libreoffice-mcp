#![cfg(unix)]

//! Real migration crash-boundary fixtures, without production fault hooks.
//! Every destructive statement targets the orchestrator's disposable database.

#[path = "support/external_database.rs"]
mod external_database;
#[path = "../src/database/schema_queries.rs"]
mod schema_queries;

use lomcp_config::Database;
use lomcp_job_store::*;
use lomcp_workspace::{Digest, Workspace};
use sha2::{Digest as _, Sha256};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

fn source(backend: DatabaseBackend) -> [&'static str; 5] {
    match backend {
        DatabaseBackend::Postgresql => [
            include_str!("../sql/adapters/postgresql/core_v10.sql"),
            include_str!("../sql/adapters/postgresql/private_audit_v7.sql"),
            include_str!("../sql/adapters/postgresql/private_receipt_v8.sql"),
            include_str!("../sql/adapters/postgresql/private_fill_v9.sql"),
            include_str!("../sql/adapters/postgresql/private_preview_v10.sql"),
        ],
        DatabaseBackend::Mariadb => [
            include_str!("../sql/adapters/mariadb/core_v10.sql"),
            include_str!("../sql/adapters/mariadb/private_audit_v7.sql"),
            include_str!("../sql/adapters/mariadb/private_receipt_v8.sql"),
            include_str!("../sql/adapters/mariadb/private_fill_v9.sql"),
            include_str!("../sql/adapters/mariadb/private_preview_v10.sql"),
        ],
        DatabaseBackend::Sqlite => panic!("external fixture backend"),
    }
}

fn statements(backend: DatabaseBackend) -> Vec<String> {
    let mut result = Vec::new();
    for source in source(backend) {
        let clean = source
            .lines()
            .filter(|line| !line.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n");
        // The frozen fixtures contain no semicolon in string literals. Keep
        // this independent from the runtime migration statement splitter.
        result.extend(
            clean
                .split(';')
                .map(str::trim)
                .filter(|sql| !sql.is_empty())
                .map(str::to_owned),
        );
    }
    assert_eq!(result.len(), 60);
    result
}

fn execute(connection: &ExternalDatabaseConnection, sql: &str) {
    let statement = compile_statement(connection.backend(), sql, 0).unwrap();
    connection.execute(&statement, Vec::new()).unwrap();
}

fn reset(connection: &ExternalDatabaseConnection, statements: &[String]) {
    execute(connection, "DROP VIEW IF EXISTS profile_unknown");
    for statement in statements.iter().rev() {
        if let Some(tail) = statement.strip_prefix("CREATE TABLE ") {
            let name = tail.split_ascii_whitespace().next().unwrap();
            assert!(
                name.bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
            );
            execute(connection, &format!("DROP TABLE IF EXISTS {name}"));
        }
    }
}

fn ledger(connection: &ExternalDatabaseConnection, workspace: &Workspace, recorded: usize) {
    let mut digest = Sha256::new();
    digest.update(b"lomcp-external-schema/v10\0");
    for body in source(connection.backend()) {
        digest.update((body.len() as u64).to_be_bytes());
        digest.update(body.as_bytes());
    }
    let source_digest = format!("{:x}", digest.finalize());
    let mut authority = Sha256::new();
    authority.update(b"lomcp-external-authority/v1\0local\0");
    authority.update(Digest::of(b"lomcp-storage/local/v1").as_str().as_bytes());
    let path = workspace.database_path();
    let bytes = path.as_os_str().as_bytes();
    authority.update((bytes.len() as u64).to_be_bytes());
    authority.update(bytes);
    let authority_digest = format!("{:x}", authority.finalize());
    let statement = compile_statement(connection.backend(),
        "INSERT INTO lomcp_schema(singleton,schema_version,source_sha256,authority_sha256,physical_sha256,state,migration_step,applied_at) VALUES(1,10,?1,?2,NULL,'applying',?3,?4)", 4).unwrap();
    connection
        .execute(
            &statement,
            vec![
                source_digest.into(),
                authority_digest.into(),
                (recorded as i64).into(),
                1_800_000_000_000_i64.into(),
            ],
        )
        .unwrap();
}

fn open(workspace: &Arc<Workspace>, database: &Database) -> Result<JobStore, Error> {
    JobStore::open_with_database(
        workspace.clone(),
        StorePolicy::default(),
        Arc::new(FixedClock),
        database,
    )
}

fn physical_digest(connection: &ExternalDatabaseConnection) -> String {
    let queries = match connection.backend() {
        DatabaseBackend::Postgresql => schema_queries::POSTGRESQL,
        DatabaseBackend::Mariadb => schema_queries::MARIADB,
        DatabaseBackend::Sqlite => unreachable!(),
    };
    let mut digest = Sha256::new();
    digest.update(b"lomcp-physical-schema/v1\0");
    for sql in queries {
        digest.update((sql.len() as u64).to_be_bytes());
        let statement = compile_statement(connection.backend(), sql, 0).unwrap();
        for row in connection
            .query(&statement, Vec::new(), 10_000)
            .unwrap()
            .rows
        {
            let DatabaseValue::Text(body) = &row[0] else {
                panic!("catalog row type");
            };
            digest.update((body.len() as u64).to_be_bytes());
            digest.update(body.as_bytes());
        }
    }
    format!("{:x}", digest.finalize())
}

#[test]
#[ignore = "requires repository database_migration_e2e.py orchestration"]
fn all_ddl_boundaries_recover_only_the_reviewed_structure() {
    let (database, backend) = external_database::database();
    let parent = PathBuf::from(external_database::required(
        "LOMCP_TEST_DATABASE_WORKSPACE_PARENT",
    ));
    let workspace =
        Arc::new(Workspace::open(&parent.canonicalize().unwrap().join("workspace")).unwrap());
    let connection = ExternalDatabaseConnection::connect(&database).unwrap();
    let statements = statements(backend);

    if backend == DatabaseBackend::Mariadb {
        // Both durable boundaries for each DDL: the ledger already advanced,
        // and the DDL committed while the ledger still describes its parent.
        for applied in 1..=statements.len() {
            for recorded in [applied, applied - 1] {
                reset(&connection, &statements);
                for statement in &statements[..applied] {
                    execute(&connection, statement);
                }
                ledger(&connection, &workspace, recorded);
                let store = open(&workspace, &database).unwrap_or_else(|error| {
                    panic!("MariaDB boundary applied={applied} recorded={recorded}: {error:?}")
                });
                assert!(store.health().unwrap().quick_check_ok);
                drop(store);
            }
        }
        reset(&connection, &statements);
        execute(&connection, &statements[0]);
        assert!(
            open(&workspace, &database).unwrap().health().is_ok(),
            "ledger table committed before ledger row"
        );
    } else {
        for applied in [1, 30, 60] {
            reset(&connection, &statements);
            let transaction = connection.transaction().unwrap();
            for sql in &statements[..applied] {
                let statement = compile_statement(backend, sql, 0).unwrap();
                transaction.execute(&statement, Vec::new()).unwrap();
            }
            transaction.rollback().unwrap();
            assert!(open(&workspace, &database).unwrap().health().is_ok());
        }
        // A committed foreign partial structure with no owned ledger may not
        // be treated as an interrupted PostgreSQL atomic initialization.
        reset(&connection, &statements);
        for statement in &statements[..10] {
            execute(&connection, statement);
        }
        assert!(open(&workspace, &database).is_err());
    }

    for mutation in [
        "ALTER TABLE store_config ADD COLUMN profile_unknown INTEGER",
        "ALTER TABLE store_config ADD CONSTRAINT profile_unknown_check CHECK(singleton>0)",
        "CREATE VIEW profile_unknown AS SELECT 1 AS value",
    ] {
        reset(&connection, &statements);
        for statement in &statements[..10] {
            execute(&connection, statement);
        }
        if backend == DatabaseBackend::Mariadb {
            ledger(&connection, &workspace, 10);
        }
        execute(&connection, mutation);
        assert!(
            open(&workspace, &database).is_err(),
            "unreviewed partial structure accepted"
        );
    }

    if backend == DatabaseBackend::Mariadb {
        for mutation in [
            "ALTER TABLE store_config ENGINE=Aria",
            "CREATE TRIGGER profile_unknown_trigger BEFORE INSERT ON store_config FOR EACH ROW SET NEW.singleton=1",
        ] {
            reset(&connection, &statements);
            for statement in &statements {
                execute(&connection, statement);
            }
            ledger(&connection, &workspace, 60);
            execute(&connection, mutation);
            assert!(
                open(&workspace, &database).is_err(),
                "engine/trigger drift accepted"
            );
        }
        reset(&connection, &statements);
        for statement in &statements[..10] {
            execute(&connection, statement);
        }
        ledger(&connection, &workspace, 8);
        assert!(
            open(&workspace, &database).is_err(),
            "two unrecorded DDLs accepted"
        );
    }

    reset(&connection, &statements);
    let store = open(&workspace, &database).unwrap();
    let expected = match backend {
        DatabaseBackend::Postgresql => include_str!("../sql/profiles/postgresql-v10.json"),
        DatabaseBackend::Mariadb => include_str!("../sql/profiles/mariadb-v10.json"),
        DatabaseBackend::Sqlite => unreachable!(),
    };
    let expected: serde_json::Value = serde_json::from_str(expected).unwrap();
    // Replacing the ledger with a self-computed digest cannot bless a changed
    // active structure: the runtime also requires the independent profile.
    execute(
        &connection,
        "ALTER TABLE store_config ADD COLUMN profile_unknown INTEGER",
    );
    assert!(store.health().is_err());
    let expected = expected["steps"][60].as_str().unwrap();
    let changed = physical_digest(&connection);
    assert_ne!(changed, expected);
    let update = compile_statement(
        backend,
        "UPDATE lomcp_schema SET physical_sha256=?1 WHERE singleton=1",
        1,
    )
    .unwrap();
    connection.execute(&update, vec![changed.into()]).unwrap();
    assert!(
        store.health().is_err(),
        "self-attestation replaced the independent schema profile"
    );
}
