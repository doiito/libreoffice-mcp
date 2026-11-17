use crate::Error;
use rusqlite::{Connection, Transaction};

type SchemaRow = (String, String, String, Option<String>);
fn schema(connection: &Connection) -> Result<Vec<SchemaRow>, Error> {
    let mut query=connection.prepare("SELECT type,name,tbl_name,sql FROM sqlite_schema WHERE substr(name,1,7)<>'sqlite_' ORDER BY type,name")?;
    Ok(query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<Vec<_>, _>>()?)
}

/// Only the exact supported legacy schema is automatically migrated. A dump
/// with custom indexes, triggers, columns or unknown constraints needs an
/// explicit operator migration rather than silently losing its semantics.
pub(crate) fn from_v1(tx: &Transaction<'_>) -> Result<(), Error> {
    let legacy = Connection::open_in_memory()?;
    legacy.execute_batch(include_str!("schema_v1.sql"))?;
    if schema(tx)? != schema(&legacy)? {
        return Err(Error::Corrupt);
    }
    let latest = include_str!("schema_v2.sql");
    let table = latest
        .split("CREATE TABLE jobs (")
        .nth(1)
        .ok_or(Error::Corrupt)?
        .split_once(") STRICT;")
        .ok_or(Error::Corrupt)?
        .0;
    // Follow SQLite's create/copy/drop/rename sequence. Foreign keys are
    // disabled by the caller before acquiring the transaction, checked before
    // commit, then enabled again. Do not rename the old table first.
    tx.execute_batch(&format!("CREATE TABLE jobs_v2 ({table}) STRICT;"))?;
    tx.execute_batch("INSERT INTO jobs_v2 SELECT * FROM jobs; DROP TABLE jobs; ALTER TABLE jobs_v2 RENAME TO jobs;")?;
    tx.execute_batch("ALTER TABLE artifacts ADD COLUMN media_type TEXT NOT NULL DEFAULT 'application/vnd.openxmlformats-officedocument.wordprocessingml.document' CHECK(media_type IN ('application/vnd.openxmlformats-officedocument.wordprocessingml.document','application/x-ndjson'));")?;
    for statement in latest
        .split(';')
        .map(str::trim)
        .filter(|s| s.starts_with("CREATE INDEX job_"))
    {
        tx.execute_batch(statement)?;
    }
    Ok(())
}

fn supported_v2(actual: &Connection) -> Result<bool, Error> {
    let standard = Connection::open_in_memory()?;
    standard.execute_batch(include_str!("schema_v2.sql"))?;
    if schema(actual)? == schema(&standard)? {
        return Ok(true);
    }
    let mut upgraded = Connection::open_in_memory()?;
    upgraded.execute_batch(include_str!("schema_v1.sql"))?;
    let tx = upgraded.transaction()?;
    from_v1(&tx)?;
    tx.commit()?;
    Ok(schema(actual)? == schema(&upgraded)?)
}
pub(crate) fn from_v2(tx: &Transaction<'_>) -> Result<(), Error> {
    if !supported_v2(tx)? {
        return Err(Error::Corrupt);
    }
    tx.execute_batch(include_str!("schema_v3_additions.sql"))?;
    Ok(())
}
pub(crate) fn validate_v3(actual: &Connection) -> Result<(), Error> {
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(include_str!("schema_v3.sql"))?;
    if schema(actual)? == schema(&fresh)? {
        return Ok(());
    }
    for old in [1, 2] {
        let mut migrated = Connection::open_in_memory()?;
        migrated.execute_batch(if old == 1 {
            include_str!("schema_v1.sql")
        } else {
            include_str!("schema_v2.sql")
        })?;
        let tx = migrated.transaction()?;
        if old == 1 {
            from_v1(&tx)?;
        }
        from_v2(&tx)?;
        tx.commit()?;
        if schema(actual)? == schema(&migrated)? {
            return Ok(());
        }
    }
    Err(Error::Corrupt)
}

pub(crate) fn from_v3(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v3(tx)?;
    tx.execute_batch(include_str!("schema_v4_additions.sql"))?;
    Ok(())
}
pub(crate) fn validate_v4(actual: &Connection) -> Result<(), Error> {
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(include_str!("schema_v4.sql"))?;
    if schema(actual)? == schema(&fresh)? {
        return Ok(());
    }
    for old in [1, 2] {
        let mut migrated = Connection::open_in_memory()?;
        migrated.execute_batch(if old == 1 {
            include_str!("schema_v1.sql")
        } else {
            include_str!("schema_v2.sql")
        })?;
        let tx = migrated.transaction()?;
        if old == 1 {
            from_v1(&tx)?;
        }
        from_v2(&tx)?;
        from_v3(&tx)?;
        tx.commit()?;
        if schema(actual)? == schema(&migrated)? {
            return Ok(());
        }
    }
    Err(Error::Corrupt)
}

pub(crate) fn from_v4(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v4(tx)?;
    tx.execute_batch(include_str!("schema_v5_additions.sql"))?;
    Ok(())
}
pub(crate) fn validate_v5(actual: &Connection) -> Result<(), Error> {
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(include_str!("schema_v5.sql"))?;
    if schema(actual)? == schema(&fresh)? {
        return Ok(());
    }
    for old in [1, 2] {
        let mut migrated = Connection::open_in_memory()?;
        migrated.execute_batch(if old == 1 {
            include_str!("schema_v1.sql")
        } else {
            include_str!("schema_v2.sql")
        })?;
        let tx = migrated.transaction()?;
        if old == 1 {
            from_v1(&tx)?;
        }
        from_v2(&tx)?;
        from_v3(&tx)?;
        from_v4(&tx)?;
        tx.commit()?;
        if schema(actual)? == schema(&migrated)? {
            return Ok(());
        }
    }
    Err(Error::Corrupt)
}

pub(crate) fn from_v5(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v5(tx)?;
    tx.execute_batch(include_str!("schema_v6_additions.sql"))?;
    Ok(())
}
pub(crate) fn validate_v6(actual: &Connection) -> Result<(), Error> {
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(include_str!("schema.sql"))?;
    if schema(actual)? == schema(&fresh)? {
        return Ok(());
    }
    for old in [1, 2] {
        let mut migrated = Connection::open_in_memory()?;
        migrated.execute_batch(if old == 1 {
            include_str!("schema_v1.sql")
        } else {
            include_str!("schema_v2.sql")
        })?;
        let tx = migrated.transaction()?;
        if old == 1 {
            from_v1(&tx)?;
        }
        from_v2(&tx)?;
        from_v3(&tx)?;
        from_v4(&tx)?;
        from_v5(&tx)?;
        tx.commit()?;
        if schema(actual)? == schema(&migrated)? {
            return Ok(());
        }
    }
    Err(Error::Corrupt)
}

pub(crate) fn from_v6(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v6(tx)?;
    tx.execute_batch(include_str!("../sql/adapters/sqlite/private_audit_v7.sql"))?;
    Ok(())
}

pub(crate) fn validate_v7(actual: &Connection) -> Result<(), Error> {
    validate_private(actual, 7)
}

pub(crate) fn from_v7(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v7(tx)?;
    let unchecked: u32 = tx.query_row(
        include_str!("../sql/portable/audit_v7_unchecked.sql"),
        [],
        |row| row.get(0),
    )?;
    if unchecked != 0 {
        return Err(Error::Corrupt);
    }
    tx.execute_batch(include_str!(
        "../sql/adapters/sqlite/private_receipt_v8.sql"
    ))?;
    Ok(())
}

pub(crate) fn validate_v8(actual: &Connection) -> Result<(), Error> {
    validate_private(actual, 8)
}

pub(crate) fn from_v8(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v8(tx)?;
    tx.execute_batch(include_str!("../sql/adapters/sqlite/private_fill_v9.sql"))?;
    Ok(())
}

pub(crate) fn validate_v9(actual: &Connection) -> Result<(), Error> {
    validate_private(actual, 9)
}

pub(crate) fn from_v9(tx: &Transaction<'_>) -> Result<(), Error> {
    validate_v9(tx)?;
    tx.execute_batch(include_str!(
        "../sql/adapters/sqlite/private_preview_v10.sql"
    ))?;
    Ok(())
}

pub(crate) fn validate_v10(actual: &Connection) -> Result<(), Error> {
    validate_private(actual, 10)
}

fn validate_private(actual: &Connection, version: u8) -> Result<(), Error> {
    for old in [0, 1, 2] {
        let mut expected = Connection::open_in_memory()?;
        expected.execute_batch(match old {
            1 => include_str!("schema_v1.sql"),
            2 => include_str!("schema_v2.sql"),
            _ => include_str!("schema.sql"),
        })?;
        let tx = expected.transaction()?;
        if old == 1 {
            from_v1(&tx)?;
        }
        if old != 0 {
            from_v2(&tx)?;
            from_v3(&tx)?;
            from_v4(&tx)?;
            from_v5(&tx)?;
        }
        from_v6(&tx)?;
        if version >= 8 {
            tx.execute_batch(include_str!(
                "../sql/adapters/sqlite/private_receipt_v8.sql"
            ))?;
        }
        if version >= 9 {
            tx.execute_batch(include_str!("../sql/adapters/sqlite/private_fill_v9.sql"))?;
        }
        if version >= 10 {
            tx.execute_batch(include_str!(
                "../sql/adapters/sqlite/private_preview_v10.sql"
            ))?;
        }
        tx.commit()?;
        if schema(actual)? == schema(&expected)? {
            return Ok(());
        }
    }
    Err(Error::Corrupt)
}
