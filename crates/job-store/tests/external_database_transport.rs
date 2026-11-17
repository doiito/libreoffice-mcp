#![cfg(unix)]

use lomcp_config::Config;
use lomcp_job_store::{
    DatabaseBackend, DatabaseValue, ExternalDatabaseConnection, compile_statement,
};
use std::{collections::HashMap, os::unix::fs::PermissionsExt, process::Command};

fn container_environment(name: &str) -> HashMap<String, String> {
    let output = Command::new("docker")
        .args(["inspect", name, "--format", "{{json .Config.Env}}"])
        .output()
        .expect("docker must be installed for the ignored real-engine test");
    assert!(
        output.status.success(),
        "required database container missing"
    );
    let values: Vec<String> = serde_json::from_slice(&output.stdout).expect("container env JSON");
    values
        .into_iter()
        .filter_map(|entry| {
            let (key, value) = entry.split_once('=')?;
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

fn configured(
    backend: DatabaseBackend,
    port: u16,
    environment: &HashMap<String, String>,
    temporary: &tempfile::TempDir,
) -> Config {
    let (name, user_key, password_key) = match backend {
        DatabaseBackend::Postgresql => ("udkp", "POSTGRES_USER", "POSTGRES_PASSWORD"),
        DatabaseBackend::Mariadb => ("dqc", "MARIADB_USER", "MARIADB_PASSWORD"),
        DatabaseBackend::Sqlite => unreachable!(),
    };
    let credentials = temporary.path().join(format!("{name}-credentials.json"));
    let body = serde_json::json!({
        "username": environment.get(user_key).expect("database test username"),
        "password": environment.get(password_key).expect("database test password"),
    });
    std::fs::write(&credentials, serde_json::to_vec(&body).unwrap()).unwrap();
    std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o600)).unwrap();
    let backend_name = match backend {
        DatabaseBackend::Postgresql => "postgresql",
        DatabaseBackend::Mariadb => "mariadb",
        DatabaseBackend::Sqlite => unreachable!(),
    };
    Config::parse(&format!(
        "[database]\nbackend='{backend_name}'\nhost='127.0.0.1'\nport={port}\ndatabase='{name}'\ncredentials_file='{}'\ntls='disable'\nallow_insecure_loopback=true\nconnect_timeout_secs=5\nstatement_timeout_secs=5\nmax_connections=2\n",
        credentials.display()
    ))
    .unwrap()
}

fn exercise(backend: DatabaseBackend, config: Config) {
    assert!(
        config
            .database
            .external()
            .unwrap()
            .load_credentials()
            .is_ok()
    );
    let connection = ExternalDatabaseConnection::connect(&config.database)
        .unwrap_or_else(|error| panic!("{backend:?} transport startup failed: {error:?}"));
    assert_eq!(connection.health().unwrap().backend, backend);

    let repeated =
        compile_statement(backend, "SELECT ?1 AS original, ?1 + ?1 AS doubled", 1).unwrap();
    let result = connection
        .query(&repeated, vec![DatabaseValue::from(21_i64)], 1)
        .unwrap();
    assert!(matches!(result.rows[0][0], DatabaseValue::Integer(21)));
    assert!(matches!(result.rows[0][1], DatabaseValue::Integer(42)));

    let table = format!(
        "lomcp_transport_{}",
        ulid::Ulid::generate().to_string().to_lowercase()
    );
    let binary_type = match backend {
        DatabaseBackend::Postgresql => "BYTEA",
        DatabaseBackend::Mariadb => "BLOB",
        DatabaseBackend::Sqlite => unreachable!(),
    };
    let create = compile_statement(
        backend,
        &format!(
            "CREATE TEMPORARY TABLE {table} (id BIGINT PRIMARY KEY, body VARCHAR(64) NOT NULL, payload {binary_type} NOT NULL)"
        ),
        0,
    )
    .unwrap();
    connection.execute(&create, Vec::new()).unwrap();
    let insert = compile_statement(
        backend,
        &format!("INSERT INTO {table}(id,body,payload) VALUES(?1,?2,?3)"),
        3,
    )
    .unwrap();
    assert_eq!(
        connection
            .execute(
                &insert,
                vec![
                    DatabaseValue::from(7_i64),
                    DatabaseValue::from("中文-value".to_owned()),
                    DatabaseValue::from(vec![0, 1, 2, 255]),
                ],
            )
            .unwrap(),
        1
    );
    let select = compile_statement(
        backend,
        &format!("SELECT id,body,payload FROM {table} WHERE id=?1"),
        1,
    )
    .unwrap();
    let result = connection
        .query(&select, vec![DatabaseValue::from(7_i64)], 1)
        .unwrap();
    assert!(matches!(result.rows[0][0], DatabaseValue::Integer(7)));
    assert!(
        matches!(&result.rows[0][1], DatabaseValue::Text(value) if value.as_str()=="中文-value")
    );
    assert!(
        matches!(&result.rows[0][2], DatabaseValue::Bytes(value) if value.as_slice()==[0,1,2,255])
    );

    let transaction = connection.transaction().unwrap();
    transaction
        .execute(
            &insert,
            vec![
                DatabaseValue::from(8_i64),
                DatabaseValue::from("rolled-back".to_owned()),
                DatabaseValue::from(vec![8]),
            ],
        )
        .unwrap();
    transaction.rollback().unwrap();
    assert!(
        connection
            .query(&select, vec![DatabaseValue::from(8_i64)], 1)
            .unwrap()
            .rows
            .is_empty()
    );

    let transaction = connection.transaction().unwrap();
    transaction
        .execute(
            &insert,
            vec![
                DatabaseValue::from(9_i64),
                DatabaseValue::from("committed".to_owned()),
                DatabaseValue::from(vec![9]),
            ],
        )
        .unwrap();
    transaction.commit().unwrap();
    assert_eq!(
        connection
            .query(&select, vec![DatabaseValue::from(9_i64)], 1)
            .unwrap()
            .rows
            .len(),
        1
    );
}

#[test]
#[ignore = "requires the reviewed local PostgreSQL 16 and MariaDB 10.11 containers"]
fn real_postgresql_and_mariadb_transport_contract() {
    let temporary = tempfile::tempdir().unwrap();
    exercise(
        DatabaseBackend::Postgresql,
        configured(
            DatabaseBackend::Postgresql,
            5432,
            &container_environment("udkp-postgres"),
            &temporary,
        ),
    );
    exercise(
        DatabaseBackend::Mariadb,
        configured(
            DatabaseBackend::Mariadb,
            3307,
            &container_environment("dqc-mariadb"),
            &temporary,
        ),
    );
}
