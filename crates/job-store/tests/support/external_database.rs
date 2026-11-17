use lomcp_config::{Database, DatabaseTls, ExternalDatabase};
use lomcp_job_store::DatabaseBackend;
use std::path::PathBuf;

pub fn required(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing orchestrator variable {name}"))
}

pub fn database() -> (Database, DatabaseBackend) {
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
