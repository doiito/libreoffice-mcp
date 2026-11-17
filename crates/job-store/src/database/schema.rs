//! Crash-safe external metadata schema bootstrap and attestation.
//!
//! PostgreSQL applies the complete schema under a transaction-scoped advisory
//! lock. MariaDB DDL commits implicitly, so a session lock plus a durable
//! `applying` ledger plus independently captured per-step profiles closes the
//! crash window. An active database must match the reviewed physical profile,
//! source/authority digests, table inventory and persisted policy.

use super::{
    DatabaseBackend, DatabaseSession, DbError, MetadataConnection, OptionalExtension, params,
};
use sha2::{Digest as _, Sha256};

const VERSION: i64 = 10;
const POSTGRESQL: [&str; 5] = [
    include_str!("../../sql/adapters/postgresql/core_v10.sql"),
    include_str!("../../sql/adapters/postgresql/private_audit_v7.sql"),
    include_str!("../../sql/adapters/postgresql/private_receipt_v8.sql"),
    include_str!("../../sql/adapters/postgresql/private_fill_v9.sql"),
    include_str!("../../sql/adapters/postgresql/private_preview_v10.sql"),
];
const MARIADB: [&str; 5] = [
    include_str!("../../sql/adapters/mariadb/core_v10.sql"),
    include_str!("../../sql/adapters/mariadb/private_audit_v7.sql"),
    include_str!("../../sql/adapters/mariadb/private_receipt_v8.sql"),
    include_str!("../../sql/adapters/mariadb/private_fill_v9.sql"),
    include_str!("../../sql/adapters/mariadb/private_preview_v10.sql"),
];

const TABLES: [&str; 30] = [
    "artifact_deletions",
    "artifacts",
    "attempts",
    "audit",
    "cas_import_sources",
    "cas_objects",
    "dedupe",
    "document_writes",
    "documents",
    "job_inputs",
    "jobs",
    "llm_calls",
    "llm_days",
    "llm_jobs",
    "llm_private_blob_checks",
    "llm_private_blobs",
    "llm_private_cache",
    "llm_private_claims",
    "llm_private_fill_authorizations",
    "llm_private_job_days",
    "llm_private_preview_requests",
    "llm_private_refs",
    "llm_private_sessions",
    "lomcp_schema",
    "native_intents",
    "object_fences",
    "storage_identity",
    "storage_publications",
    "store_config",
    "template_aliases",
];

#[derive(Debug)]
struct Ledger {
    version: i64,
    source: String,
    authority: String,
    physical: Option<String>,
    state: String,
    step: i64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SchemaProfile {
    schema_version: u32,
    engine: String,
    engine_series: String,
    source_sha256: String,
    catalog_queries_sha256: String,
    steps: Vec<String>,
}

fn catalog_queries(backend: DatabaseBackend) -> Result<&'static [&'static str], DbError> {
    match backend {
        DatabaseBackend::Postgresql => Ok(super::schema_queries::POSTGRESQL),
        DatabaseBackend::Mariadb => Ok(super::schema_queries::MARIADB),
        DatabaseBackend::Sqlite => Err(DbError::Corrupt),
    }
}

fn schema_profile(backend: DatabaseBackend) -> Result<SchemaProfile, DbError> {
    let (source, engine, series) = match backend {
        DatabaseBackend::Postgresql => (
            include_str!("../../sql/profiles/postgresql-v10.json"),
            "postgresql",
            "16",
        ),
        DatabaseBackend::Mariadb => (
            include_str!("../../sql/profiles/mariadb-v10.json"),
            "mariadb",
            "10.11",
        ),
        DatabaseBackend::Sqlite => return Err(DbError::Corrupt),
    };
    let profile: SchemaProfile = serde_json::from_str(source).map_err(|_| DbError::Corrupt)?;
    let query_digest = format!(
        "{:x}",
        Sha256::digest(catalog_queries(backend)?.join("\0").as_bytes())
    );
    if profile.schema_version != 1
        || profile.engine != engine
        || profile.engine_series != series
        || profile.source_sha256 != source_digest(backend)?
        || profile.catalog_queries_sha256 != query_digest
        || profile.steps.len() != all_statements(backend)?.len() + 1
        || profile.steps.iter().any(|digest| {
            digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        return Err(DbError::Corrupt);
    }
    Ok(profile)
}

fn verify_engine_series(
    session: &impl DatabaseSession,
    backend: DatabaseBackend,
) -> Result<(), DbError> {
    let version: String = session.query_row("SELECT version()", [], |row| row.get(0))?;
    match backend {
        DatabaseBackend::Postgresql if version.starts_with("PostgreSQL 16.") => Ok(()),
        DatabaseBackend::Mariadb
            if version.starts_with("10.11.") && version.contains("MariaDB") =>
        {
            Ok(())
        }
        _ => Err(DbError::Corrupt),
    }
}

fn observed_mariadb_step(
    profile: &SchemaProfile,
    recorded: i64,
    physical: &str,
) -> Result<usize, DbError> {
    let step = usize::try_from(recorded).map_err(|_| DbError::Corrupt)?;
    if step >= profile.steps.len() {
        return Err(DbError::Corrupt);
    }
    // Step zero exists only between creating the ledger table and recording
    // its first completed DDL. No second DDL may run before that advancement.
    let base = step.max(1);
    if profile.steps[base] == physical {
        return Ok(base);
    }
    if step != 0
        && profile
            .steps
            .get(step + 1)
            .is_some_and(|expected| expected == physical)
    {
        return Ok(step + 1);
    }
    Err(DbError::Corrupt)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Quote {
    Single,
    Double,
    LineComment,
    BlockComment,
}

fn sources(backend: DatabaseBackend) -> Result<&'static [&'static str; 5], DbError> {
    match backend {
        DatabaseBackend::Postgresql => Ok(&POSTGRESQL),
        DatabaseBackend::Mariadb => Ok(&MARIADB),
        DatabaseBackend::Sqlite => Err(DbError::Corrupt),
    }
}

fn source_digest(backend: DatabaseBackend) -> Result<String, DbError> {
    let mut hash = Sha256::new();
    hash.update(b"lomcp-external-schema/v10\0");
    for source in sources(backend)? {
        hash.update((source.len() as u64).to_be_bytes());
        hash.update(source.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn statements(source: &str) -> Result<Vec<String>, DbError> {
    let bytes = source.as_bytes();
    let mut output = Vec::new();
    let mut statement = String::new();
    let mut quote = None;
    let mut index = 0;
    while index < bytes.len() {
        match quote {
            Some(Quote::Single) => {
                if bytes[index] == b'\'' {
                    statement.push('\'');
                    if bytes.get(index + 1) == Some(&b'\'') {
                        statement.push('\'');
                        index += 2;
                        continue;
                    }
                    quote = None;
                    index += 1;
                } else if bytes[index].is_ascii() {
                    statement.push(bytes[index] as char);
                    index += 1;
                } else {
                    let character = source[index..].chars().next().ok_or(DbError::Corrupt)?;
                    statement.push(character);
                    index += character.len_utf8();
                }
            }
            Some(Quote::Double) => {
                if bytes[index] == b'"' {
                    statement.push('"');
                    if bytes.get(index + 1) == Some(&b'"') {
                        statement.push('"');
                        index += 2;
                        continue;
                    }
                    quote = None;
                    index += 1;
                } else if bytes[index].is_ascii() {
                    statement.push(bytes[index] as char);
                    index += 1;
                } else {
                    let character = source[index..].chars().next().ok_or(DbError::Corrupt)?;
                    statement.push(character);
                    index += character.len_utf8();
                }
            }
            Some(Quote::LineComment) => {
                if bytes[index] == b'\n' {
                    quote = None;
                    statement.push('\n');
                }
                index += 1;
            }
            Some(Quote::BlockComment) => {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    quote = None;
                    statement.push(' ');
                    index += 2;
                } else {
                    index += 1;
                }
            }
            None => match bytes[index] {
                b'\'' => {
                    quote = Some(Quote::Single);
                    statement.push('\'');
                    index += 1;
                }
                b'"' => {
                    quote = Some(Quote::Double);
                    statement.push('"');
                    index += 1;
                }
                b'-' if bytes.get(index + 1) == Some(&b'-') => {
                    quote = Some(Quote::LineComment);
                    index += 2;
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    quote = Some(Quote::BlockComment);
                    index += 2;
                }
                b';' => {
                    let item = statement.trim();
                    if !item.is_empty() {
                        output.push(item.to_owned());
                    }
                    statement.clear();
                    index += 1;
                }
                byte if byte.is_ascii() => {
                    statement.push(byte as char);
                    index += 1;
                }
                _ => {
                    let character = source[index..].chars().next().ok_or(DbError::Corrupt)?;
                    statement.push(character);
                    index += character.len_utf8();
                }
            },
        }
    }
    if quote.is_some_and(|value| value != Quote::LineComment) || !statement.trim().is_empty() {
        return Err(DbError::Corrupt);
    }
    if output.is_empty() {
        return Err(DbError::Corrupt);
    }
    Ok(output)
}

fn all_statements(backend: DatabaseBackend) -> Result<Vec<String>, DbError> {
    let mut output = Vec::new();
    for source in sources(backend)? {
        output.extend(statements(source)?);
    }
    Ok(output)
}

fn table_count(session: &impl DatabaseSession, backend: DatabaseBackend) -> Result<i64, DbError> {
    let sql = match backend {
        DatabaseBackend::Postgresql => {
            "SELECT CAST(COUNT(*) AS BIGINT) FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE'"
        }
        DatabaseBackend::Mariadb => {
            "SELECT CAST(COUNT(*) AS SIGNED) FROM information_schema.tables WHERE table_schema=DATABASE() AND table_type='BASE TABLE'"
        }
        DatabaseBackend::Sqlite => return Err(DbError::Corrupt),
    };
    session.query_row(sql, [], |row| row.get(0))
}

fn table_exists(
    session: &impl DatabaseSession,
    backend: DatabaseBackend,
    table: &str,
) -> Result<bool, DbError> {
    let sql = match backend {
        DatabaseBackend::Postgresql => {
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE' AND table_name=?1)"
        }
        DatabaseBackend::Mariadb => {
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema=DATABASE() AND table_type='BASE TABLE' AND table_name=?1)"
        }
        DatabaseBackend::Sqlite => return Err(DbError::Corrupt),
    };
    session.query_row(sql, [table], |row| row.get(0))
}

fn validate_inventory(
    session: &impl DatabaseSession,
    backend: DatabaseBackend,
) -> Result<(), DbError> {
    if table_count(session, backend)? != TABLES.len() as i64 {
        return Err(DbError::Corrupt);
    }
    for table in TABLES {
        if !table_exists(session, backend, table)? {
            return Err(DbError::Corrupt);
        }
    }
    Ok(())
}

fn ledger(session: &impl DatabaseSession) -> Result<Option<Ledger>, DbError> {
    session
        .query_row(
            "SELECT schema_version,source_sha256,authority_sha256,physical_sha256,state,migration_step FROM lomcp_schema WHERE singleton=1",
            [],
            |row| {
                Ok(Ledger {
                    version: row.get(0)?,
                    source: row.get(1)?,
                    authority: row.get(2)?,
                    physical: row.get(3)?,
                    state: row.get(4)?,
                    step: row.get(5)?,
                })
            },
        )
        .optional()
}

fn append_rows(
    session: &impl DatabaseSession,
    sql: &str,
    hash: &mut Sha256,
) -> Result<(), DbError> {
    let mut statement = session.prepare(sql)?;
    for row in statement.query_map([], |row| row.get::<_, String>(0))? {
        let row = row?;
        hash.update((row.len() as u64).to_be_bytes());
        hash.update(row.as_bytes());
    }
    Ok(())
}

fn physical_digest(
    session: &impl DatabaseSession,
    backend: DatabaseBackend,
) -> Result<String, DbError> {
    let queries = catalog_queries(backend)?;
    let mut hash = Sha256::new();
    hash.update(b"lomcp-physical-schema/v1\0");
    for query in queries {
        hash.update((query.len() as u64).to_be_bytes());
        append_rows(session, query, &mut hash)?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn policy(session: &impl DatabaseSession, expected: &str, create: bool) -> Result<(), DbError> {
    let persisted = session
        .query_row(
            "SELECT policy FROM store_config WHERE singleton=1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match persisted {
        Some(value) if value == expected => Ok(()),
        Some(_) => Err(DbError::Conflict),
        None if create => {
            if session.execute(
                "INSERT INTO store_config(singleton,policy) VALUES(1,?1)",
                [expected],
            )? == 1
            {
                Ok(())
            } else {
                Err(DbError::Corrupt)
            }
        }
        None => Err(DbError::Corrupt),
    }
}

fn validate_active(
    session: &impl DatabaseSession,
    backend: DatabaseBackend,
    expected_source: &str,
    expected_authority: &str,
    expected_policy: &str,
) -> Result<(), DbError> {
    validate_inventory(session, backend)?;
    let row = ledger(session)?.ok_or(DbError::Corrupt)?;
    let expected_step =
        i64::try_from(all_statements(backend)?.len()).map_err(|_| DbError::Corrupt)?;
    if row.version != VERSION
        || row.source != expected_source
        || row.authority != expected_authority
        || row.state != "active"
        || row.step != expected_step
    {
        return Err(DbError::Corrupt);
    }
    let expected_physical = row.physical.ok_or(DbError::Corrupt)?;
    let profile = schema_profile(backend)?;
    if profile.steps.last() != Some(&expected_physical)
        || physical_digest(session, backend)? != expected_physical
    {
        return Err(DbError::Corrupt);
    }
    policy(session, expected_policy, false)
}

fn initialize_postgresql(
    connection: &mut MetadataConnection,
    source: &str,
    authority: &str,
    policy_json: &str,
    now: i64,
) -> Result<(), DbError> {
    let tx = connection.schema_transaction()?;
    let _: i64 = tx.query_row(
        "SELECT CAST(1 AS BIGINT) FROM pg_advisory_xact_lock(hashtextextended(current_database(),0))",
        [],
        |row| row.get(0),
    )?;
    let count = table_count(&tx, DatabaseBackend::Postgresql)?;
    if count == 0 {
        let profile = schema_profile(DatabaseBackend::Postgresql)?;
        if physical_digest(&tx, DatabaseBackend::Postgresql)? != profile.steps[0] {
            return Err(DbError::Corrupt);
        }
        for statement in all_statements(DatabaseBackend::Postgresql)? {
            tx.execute(&statement, [])?;
        }
        policy(&tx, policy_json, true)?;
        if tx.execute(
            "INSERT INTO lomcp_schema(singleton,schema_version,source_sha256,authority_sha256,physical_sha256,state,migration_step,applied_at) VALUES(1,?1,?2,?3,NULL,'applying',?4,?5)",
            params![VERSION, source, authority, 0_i64, now],
        )? != 1
        {
            return Err(DbError::Corrupt);
        }
        validate_inventory(&tx, DatabaseBackend::Postgresql)?;
        let physical = physical_digest(&tx, DatabaseBackend::Postgresql)?;
        if profile.steps.last() != Some(&physical) {
            return Err(DbError::Corrupt);
        }
        if tx.execute(
            "UPDATE lomcp_schema SET physical_sha256=?1,state='active',migration_step=?2,applied_at=?3 WHERE singleton=1 AND state='applying'",
            params![physical, i64::try_from(all_statements(DatabaseBackend::Postgresql)?.len()).map_err(|_| DbError::Corrupt)?, now],
        )? != 1
        {
            return Err(DbError::Corrupt);
        }
    } else {
        validate_active(
            &tx,
            DatabaseBackend::Postgresql,
            source,
            authority,
            policy_json,
        )?;
    }
    tx.commit()
}

fn initialize_mariadb_locked(
    connection: &MetadataConnection,
    source: &str,
    authority: &str,
    policy_json: &str,
    now: i64,
) -> Result<(), DbError> {
    let profile = schema_profile(DatabaseBackend::Mariadb)?;
    let mut count = table_count(connection, DatabaseBackend::Mariadb)?;
    if count == 0 {
        if physical_digest(connection, DatabaseBackend::Mariadb)? != profile.steps[0] {
            return Err(DbError::Corrupt);
        }
        let first = all_statements(DatabaseBackend::Mariadb)?
            .into_iter()
            .next()
            .ok_or(DbError::Corrupt)?;
        connection.execute(&first, [])?;
        count = 1;
    }
    let schema_exists = table_exists(connection, DatabaseBackend::Mariadb, "lomcp_schema")?;
    if !schema_exists {
        return Err(DbError::Corrupt);
    }
    let mut row = ledger(connection)?;
    if row.is_none() {
        if count != 1 || physical_digest(connection, DatabaseBackend::Mariadb)? != profile.steps[1]
        {
            return Err(DbError::Corrupt);
        }
        if connection.execute(
            "INSERT INTO lomcp_schema(singleton,schema_version,source_sha256,authority_sha256,physical_sha256,state,migration_step,applied_at) VALUES(1,?1,?2,?3,NULL,'applying',?4,?5)",
            params![VERSION, source, authority, 0_i64, now],
        )? != 1
        {
            return Err(DbError::Corrupt);
        }
        row = ledger(connection)?;
    }
    let row = row.ok_or(DbError::Corrupt)?;
    if row.version != VERSION || row.source != source || row.authority != authority {
        return Err(DbError::Corrupt);
    }
    if row.state == "active" {
        return validate_active(
            connection,
            DatabaseBackend::Mariadb,
            source,
            authority,
            policy_json,
        );
    }
    if row.state != "applying" || row.physical.is_some() {
        return Err(DbError::Corrupt);
    }
    let observed = physical_digest(connection, DatabaseBackend::Mariadb)?;
    let completed = observed_mariadb_step(&profile, row.step, &observed)?;
    if connection.execute(
        "UPDATE lomcp_schema SET migration_step=?1 WHERE singleton=1 AND state='applying'",
        [i64::try_from(completed).map_err(|_| DbError::Corrupt)?],
    )? != 1
    {
        return Err(DbError::Corrupt);
    }
    for (index, statement) in all_statements(DatabaseBackend::Mariadb)?
        .into_iter()
        .enumerate()
        .skip(completed)
    {
        connection.execute(&statement, [])?;
        if physical_digest(connection, DatabaseBackend::Mariadb)? != profile.steps[index + 1] {
            return Err(DbError::Corrupt);
        }
        if connection.execute(
            "UPDATE lomcp_schema SET migration_step=?1 WHERE singleton=1 AND state='applying'",
            [i64::try_from(index + 1).map_err(|_| DbError::Corrupt)?],
        )? != 1
        {
            return Err(DbError::Corrupt);
        }
    }
    policy(connection, policy_json, true)?;
    validate_inventory(connection, DatabaseBackend::Mariadb)?;
    let physical = physical_digest(connection, DatabaseBackend::Mariadb)?;
    if connection.execute(
        "UPDATE lomcp_schema SET physical_sha256=?1,state='active',applied_at=?2 WHERE singleton=1 AND state='applying' AND physical_sha256 IS NULL",
        params![physical, now],
    )? != 1
    {
        return Err(DbError::Corrupt);
    }
    validate_active(
        connection,
        DatabaseBackend::Mariadb,
        source,
        authority,
        policy_json,
    )
}

fn initialize_mariadb(
    connection: &MetadataConnection,
    source: &str,
    authority: &str,
    policy_json: &str,
    now: i64,
) -> Result<(), DbError> {
    let locked: Option<i64> = connection.query_row(
        "SELECT GET_LOCK(CONCAT('lomcp-schema:',DATABASE()),30)",
        [],
        |row| row.get(0),
    )?;
    if locked != Some(1) {
        return Err(DbError::Busy);
    }
    let result = initialize_mariadb_locked(connection, source, authority, policy_json, now);
    let released: Result<Option<i64>, DbError> = connection.query_row(
        "SELECT RELEASE_LOCK(CONCAT('lomcp-schema:',DATABASE()))",
        [],
        |row| row.get(0),
    );
    match (result, released) {
        (Err(error), _) => Err(error),
        (Ok(()), Ok(Some(1))) => Ok(()),
        (Ok(()), _) => Err(DbError::Unavailable),
    }
}

pub(crate) fn initialize_external_schema(
    connection: &mut MetadataConnection,
    authority_sha256: &str,
    policy_json: &str,
    now: i64,
) -> Result<(), DbError> {
    if now < 0
        || policy_json.is_empty()
        || authority_sha256.len() != 64
        || !authority_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(DbError::Corrupt);
    }
    let backend = connection.backend();
    verify_engine_series(connection, backend)?;
    let source = source_digest(backend)?;
    match backend {
        DatabaseBackend::Postgresql => {
            initialize_postgresql(connection, &source, authority_sha256, policy_json, now)
        }
        DatabaseBackend::Mariadb => {
            initialize_mariadb(connection, &source, authority_sha256, policy_json, now)
        }
        DatabaseBackend::Sqlite => Err(DbError::Corrupt),
    }
}

pub(crate) fn validate_external_schema(
    connection: &MetadataConnection,
    authority_sha256: &str,
    policy_json: &str,
) -> Result<(), DbError> {
    let backend = connection.backend();
    let source = source_digest(backend)?;
    validate_active(connection, backend, &source, authority_sha256, policy_json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_schema_is_single_statement_bounded_and_inventory_is_exact() {
        for backend in [DatabaseBackend::Postgresql, DatabaseBackend::Mariadb] {
            let statements = all_statements(backend).unwrap();
            assert!(statements.len() > TABLES.len());
            assert!(statements.iter().all(|statement| {
                !statement.contains(';') && !statement.is_empty() && statement.len() < 64 * 1024
            }));
            let mut tables = statements
                .iter()
                .filter_map(|statement| {
                    statement
                        .strip_prefix("CREATE TABLE ")
                        .and_then(|rest| rest.split_ascii_whitespace().next())
                })
                .collect::<Vec<_>>();
            tables.sort_unstable();
            assert_eq!(tables, TABLES);
        }
    }

    #[test]
    fn profiles_bind_source_queries_and_only_admit_one_unrecorded_ddl() {
        for backend in [DatabaseBackend::Postgresql, DatabaseBackend::Mariadb] {
            let profile = schema_profile(backend).unwrap();
            assert_eq!(profile.steps.len(), 61);
        }
        let profile = schema_profile(DatabaseBackend::Mariadb).unwrap();
        assert_eq!(
            observed_mariadb_step(&profile, 0, &profile.steps[1]).unwrap(),
            1
        );
        assert!(observed_mariadb_step(&profile, 0, &profile.steps[2]).is_err());
        for recorded in 1..profile.steps.len() {
            assert_eq!(
                observed_mariadb_step(&profile, recorded as i64, &profile.steps[recorded]).unwrap(),
                recorded
            );
            if recorded + 1 < profile.steps.len() {
                assert_eq!(
                    observed_mariadb_step(&profile, recorded as i64, &profile.steps[recorded + 1])
                        .unwrap(),
                    recorded + 1
                );
            }
            assert!(observed_mariadb_step(&profile, recorded as i64, &"f".repeat(64)).is_err());
        }
        assert!(observed_mariadb_step(&profile, -1, &profile.steps[1]).is_err());
        assert!(observed_mariadb_step(&profile, 61, &profile.steps[60]).is_err());
    }

    #[test]
    fn parser_handles_comments_quotes_and_unicode_without_accepting_trailing_sql() {
        assert_eq!(
            statements(
                "-- header;\nCREATE TABLE x (v TEXT CHECK(v='a;''b')); /* ; */ SELECT \"列;\";"
            )
            .unwrap(),
            ["CREATE TABLE x (v TEXT CHECK(v='a;''b'))", "SELECT \"列;\""]
        );
        assert!(statements("SELECT 1").is_err());
        assert!(statements("SELECT 'unterminated;").is_err());
    }
}
