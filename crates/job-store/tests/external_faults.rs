#![cfg(unix)]

#[path = "support/external_database.rs"]
mod external_database;

use lomcp_config::{Database, DatabaseTls, ExternalDatabase};
use lomcp_job_store::*;
use lomcp_workspace::{Digest, IoBudget, TenantId, Workspace};
use std::{
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

fn settings(database: &mut Database) -> &mut ExternalDatabase {
    match database {
        Database::Postgresql(value) | Database::Mariadb(value) => value,
        Database::Sqlite {} => unreachable!(),
    }
}

fn query(connection: &ExternalDatabaseConnection, sql: &str) -> ExternalQueryResult {
    connection
        .query(
            &compile_statement(connection.backend(), sql, 0).unwrap(),
            vec![],
            1,
        )
        .unwrap()
}

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

fn request() -> Submission {
    Submission {
        tenant: TenantId::parse("fault-tenant").unwrap(),
        operation: Operation::Analyze,
        input_digest: Digest::of(b"fault-input"),
        engine_revision: Digest::of(b"fault-engine"),
        context: CanonicalJson::parse("{}").unwrap(),
        body: CanonicalJson::parse("{}").unwrap(),
        idempotency_key: Some("uncertain-commit".into()),
        reserve_bytes: 0,
        timeout_ms: 60_000,
    }
}

fn conflict_round(
    first: &ExternalDatabaseConnection,
    second: &ExternalDatabaseConnection,
    serializable: bool,
) -> Vec<Result<(), ExternalDatabaseError>> {
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        [first, second]
            .into_iter()
            .enumerate()
            .map(|(index, connection)| {
                let barrier = &barrier;
                scope.spawn(move || {
                    let tx = connection.transaction().unwrap();
                    let plan = |sql| compile_statement(connection.backend(), sql, 0).unwrap();
                    if serializable {
                        tx.execute(
                            &plan("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE"),
                            vec![],
                        )
                        .unwrap();
                        tx.query(
                            &plan("SELECT counter_value FROM lomcp_fault_locks WHERE id=1"),
                            vec![],
                            1,
                        )
                        .unwrap();
                    } else {
                        let sql = if index == 0 {
                            "UPDATE lomcp_fault_locks SET counter_value=counter_value+1 WHERE id=1"
                        } else {
                            "UPDATE lomcp_fault_locks SET counter_value=counter_value+1 WHERE id=2"
                        };
                        tx.execute(&plan(sql), vec![]).unwrap();
                    }
                    barrier.wait();
                    let sql = if serializable || index == 1 {
                        "UPDATE lomcp_fault_locks SET counter_value=counter_value+1 WHERE id=1"
                    } else {
                        "UPDATE lomcp_fault_locks SET counter_value=counter_value+1 WHERE id=2"
                    };
                    match tx.execute(&plan(sql), vec![]) {
                        Ok(_) => tx.commit(),
                        Err(error) => {
                            tx.rollback().unwrap();
                            Err(error)
                        }
                    }
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    })
}

#[test]
#[ignore = "requires repository database_transport_e2e.py TLS and protocol orchestration"]
fn real_tls_timeouts_and_observed_commit_acknowledgement_loss() {
    let (plain, backend) = external_database::database();
    let parent = PathBuf::from(external_database::required(
        "LOMCP_TEST_DATABASE_WORKSPACE_PARENT",
    ));
    let mut tls = plain.clone();
    settings(&mut tls).tls = DatabaseTls::VerifyFull;
    settings(&mut tls).allow_insecure_loopback = false;
    settings(&mut tls).ca_file = Some(PathBuf::from(external_database::required(
        "LOMCP_TEST_DATABASE_CA",
    )));
    let encrypted = ExternalDatabaseConnection::connect(&tls).unwrap();
    encrypted.health().unwrap();
    let active = query(
        &encrypted,
        match backend {
            DatabaseBackend::Postgresql => {
                "SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid=pg_catalog.pg_backend_pid()"
            }
            DatabaseBackend::Mariadb => {
                "SELECT VARIABLE_VALUE FROM information_schema.SESSION_STATUS WHERE VARIABLE_NAME='SSL_CIPHER'"
            }
            DatabaseBackend::Sqlite => unreachable!(),
        },
    );
    assert!(
        matches!(&active.rows[0][0], DatabaseValue::Boolean(true))
            || matches!(&active.rows[0][0], DatabaseValue::Text(value) if !value.is_empty())
    );
    drop(encrypted);

    let mut bad_ca = tls.clone();
    settings(&mut bad_ca).ca_file = Some(PathBuf::from(external_database::required(
        "LOMCP_TEST_DATABASE_WRONG_CA",
    )));
    assert!(
        matches!(
            ExternalDatabaseConnection::connect(&bad_ca),
            Err(ExternalDatabaseError::Unavailable)
        ),
        "wrong CA accepted"
    );
    let mut bad_host = tls.clone();
    // Opaque relay reaches the same real TLS endpoint at a different IP;
    // certificate contains 127.0.0.1 only. No DNS/connect failure can pass.
    settings(&mut bad_host).host = "127.0.0.2".into();
    settings(&mut bad_host).port =
        external_database::required("LOMCP_TEST_DATABASE_WRONG_HOST_PORT")
            .parse()
            .unwrap();
    assert!(
        matches!(
            ExternalDatabaseConnection::connect(&bad_host),
            Err(ExternalDatabaseError::Unavailable)
        ),
        "wrong hostname accepted"
    );
    let mut no_tls = tls.clone();
    settings(&mut no_tls).port = external_database::required("LOMCP_TEST_DATABASE_NO_TLS_PORT")
        .parse()
        .unwrap();
    assert!(
        matches!(
            ExternalDatabaseConnection::connect(&no_tls),
            Err(ExternalDatabaseError::Unavailable)
        ),
        "TLS requirement fell back to plaintext"
    );

    let credentials = tls.external().unwrap().load_credentials().unwrap();
    let wrong_secret = parent.join("wrong-credentials.json");
    std::fs::write(
        &wrong_secret,
        serde_json::to_vec(&serde_json::json!({
            "username": credentials.username(), "password": ulid::Ulid::generate().to_string()
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::set_permissions(&wrong_secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut bad_auth = tls.clone();
    settings(&mut bad_auth).credentials_file = wrong_secret;
    assert!(matches!(
        ExternalDatabaseConnection::connect(&bad_auth),
        Err(ExternalDatabaseError::Authentication)
    ));

    // A stalled handshake must not block the startup receiver or thread join.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut stalled = plain.clone();
    settings(&mut stalled).port = listener.local_addr().unwrap().port();
    settings(&mut stalled).connect_timeout_secs = 1;
    let (release, released) = std::sync::mpsc::channel::<()>();
    let peer = std::thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        let _ = released.recv_timeout(Duration::from_secs(5));
    });
    let started = Instant::now();
    assert!(matches!(
        ExternalDatabaseConnection::connect(&stalled),
        Err(ExternalDatabaseError::Timeout)
    ));
    assert!(started.elapsed() < Duration::from_secs(3));
    drop(release);
    peer.join().unwrap();

    let mut short = tls.clone();
    settings(&mut short).statement_timeout_secs = 1;
    let connection = ExternalDatabaseConnection::connect(&short).unwrap();
    let slow = compile_statement(
        backend,
        match backend {
            DatabaseBackend::Postgresql => "SELECT CAST(1 AS BIGINT) FROM pg_catalog.pg_sleep(3)",
            DatabaseBackend::Mariadb => "SELECT CAST(SLEEP(3) AS SIGNED)",
            DatabaseBackend::Sqlite => unreachable!(),
        },
        0,
    )
    .unwrap();
    let started = Instant::now();
    match connection.query(&slow, vec![], 1) {
        Err(ExternalDatabaseError::Timeout) => {}
        Err(error) => panic!("slow statement wrong fixed error category: {error:?}"),
        Ok(_) => panic!("slow statement completed outside its configured limit"),
    }
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(matches!(
        connection.health(),
        Err(ExternalDatabaseError::Closed)
    ));
    drop(connection);

    // Real business COMMIT: proxy observes and discards server success. No
    // client success, reconnect, retry or synthetic injected error is used.
    let mut proxied = plain.clone();
    settings(&mut proxied).port = external_database::required("LOMCP_TEST_DATABASE_PROXY_PORT")
        .parse()
        .unwrap();
    let root = parent.canonicalize().unwrap().join("workspace");
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let store = JobStore::open_with_database(
        workspace.clone(),
        StorePolicy::default(),
        Arc::new(FixedClock),
        &proxied,
    )
    .unwrap();
    std::fs::write(parent.join("arm-commit"), "cut-next-commit/v1\n").unwrap();
    assert!(
        store.enqueue(request()).is_err(),
        "missing commit acknowledgement reported success"
    );
    assert_eq!(
        std::fs::read_to_string(parent.join("commit-observed")).unwrap(),
        "server-commit-success/v1\n"
    );
    let independent = ExternalDatabaseConnection::connect(&plain).unwrap();
    let count = query(&independent, "SELECT COUNT(*) FROM jobs");
    assert!(
        matches!(count.rows[0][0], DatabaseValue::Integer(1)),
        "server commit did not persist"
    );
    assert!(
        store.enqueue(request()).is_err(),
        "broken connection silently reconnected"
    );
    drop(store);
    drop(workspace);
    let workspace = Arc::new(Workspace::open(&root).unwrap());
    let reopened = JobStore::open_with_database(
        workspace.clone(),
        StorePolicy::default(),
        Arc::new(FixedClock),
        &plain,
    )
    .unwrap();
    let replay = reopened.enqueue(request()).unwrap();
    assert!(replay.reused, "uncertain committed job was duplicated");
    let count = query(&independent, "SELECT COUNT(*) FROM jobs");
    assert!(matches!(count.rows[0][0], DatabaseValue::Integer(1)));
    assert_eq!(
        reopened
            .status(&request().tenant, &replay.id)
            .unwrap()
            .state,
        JobState::Queued
    );

    // A real row-lock wait during startup is bounded by the remaining shared
    // IoBudget, including cancellation, rather than a fresh statement limit.
    for cancel in [false, true] {
        let gate = independent.transaction().unwrap();
        let lock = compile_statement(
            backend,
            "SELECT singleton FROM store_config WHERE singleton=1 FOR UPDATE",
            0,
        )
        .unwrap();
        assert!(matches!(
            gate.query(&lock, vec![], 1).unwrap().rows[0][0],
            DatabaseValue::Integer(1)
        ));
        let budget = IoBudget::new(if cancel {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(750)
        });
        let cancellation = cancel.then(|| {
            let budget = budget.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                budget.cancel();
            })
        });
        let started = Instant::now();
        let result = JobStore::open_with_database_and_budget(
            workspace.clone(),
            StorePolicy::default(),
            Arc::new(FixedClock),
            &plain,
            &budget,
        );
        assert!(
            matches!(
                result,
                Err(Error::DatabaseStartup {
                    stage: "private audit recovery",
                    source: DatabaseError::Timeout
                })
            ),
            "startup did not stop at the held writer row with fixed timeout category"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "startup budget reset across metadata stages"
        );
        if let Some(thread) = cancellation {
            thread.join().unwrap();
        }
        gate.rollback().unwrap();
        reopened.health().unwrap();
        assert!(reopened.enqueue(request()).unwrap().reused);
    }
    let gate = independent.transaction().unwrap();
    gate.query(
        &compile_statement(
            backend,
            "SELECT singleton FROM store_config WHERE singleton=1 FOR UPDATE",
            0,
        )
        .unwrap(),
        vec![],
        1,
    )
    .unwrap();
    let observer = ExternalDatabaseConnection::connect(&plain).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let mut request = request();
            request.idempotency_key = Some("shutdown-blocked-writer".into());
            reopened.enqueue(request)
        });
        let wait_sql = match backend {
            DatabaseBackend::Postgresql => {
                "SELECT COUNT(*) FROM pg_catalog.pg_stat_activity WHERE datname=pg_catalog.current_database() AND wait_event_type='Lock'"
            }
            DatabaseBackend::Mariadb => {
                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE DB=DATABASE() AND COMMAND='Execute' AND INFO='SELECT singleton FROM store_config WHERE singleton=1 FOR UPDATE' AND TIME>=1"
            }
            DatabaseBackend::Sqlite => unreachable!(),
        };
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if matches!(query(&observer, wait_sql).rows[0][0], DatabaseValue::Integer(value) if value > 0)
            {
                break;
            }
            assert!(
                Instant::now() < until,
                "writer never entered a real database lock wait"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let reader = scope.spawn(|| reopened.status(&request().tenant, &replay.id));
        let started = Instant::now();
        reopened.begin_shutdown_deadline(Instant::now() + Duration::from_millis(200));
        reopened.begin_shutdown_deadline(Instant::now() + Duration::from_secs(5));
        assert!(matches!(
            writer.join().unwrap(),
            Err(Error::Database(DatabaseError::Timeout))
        ));
        assert!(matches!(
            reader.join().unwrap(),
            Err(Error::Database(DatabaseError::Timeout))
        ));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "shutdown extended its original metadata deadline"
        );
    });
    gate.rollback().unwrap();
    assert!(
        reopened.health().is_err(),
        "expired owner admitted new metadata IO"
    );
    drop(reopened);
    drop(workspace);
    // Separate transport-only fixture, after closing the attested JobStore.
    // Do not add foreign test tables to a live production metadata authority.
    for sql in [
        "CREATE TABLE lomcp_fault_locks (id BIGINT PRIMARY KEY,counter_value BIGINT NOT NULL)",
        "INSERT INTO lomcp_fault_locks(id,counter_value) VALUES(1,0),(2,0)",
    ] {
        independent
            .execute(&compile_statement(backend, sql, 0).unwrap(), vec![])
            .unwrap();
    }
    let second = ExternalDatabaseConnection::connect(&tls).unwrap();
    let result = conflict_round(&independent, &second, false);
    assert_eq!(result.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        result
            .iter()
            .filter(|result| **result == Err(ExternalDatabaseError::Deadlock))
            .count(),
        1
    );
    independent.health().unwrap();
    second.health().unwrap();
    let sum = query(
        &independent,
        "SELECT SUM(counter_value) FROM lomcp_fault_locks",
    );
    assert!(matches!(sum.rows[0][0], DatabaseValue::Integer(2)));
    if backend == DatabaseBackend::Postgresql {
        let result = conflict_round(&independent, &second, true);
        assert_eq!(result.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            result
                .iter()
                .filter(|result| **result == Err(ExternalDatabaseError::Serialization))
                .count(),
            1
        );
        independent.health().unwrap();
        second.health().unwrap();
        let sum = query(
            &independent,
            "SELECT SUM(counter_value) FROM lomcp_fault_locks",
        );
        assert!(matches!(sum.rows[0][0], DatabaseValue::Integer(3)));
    }
    independent
        .execute(
            &compile_statement(backend, "DROP TABLE lomcp_fault_locks", 0).unwrap(),
            vec![],
        )
        .unwrap();
}
