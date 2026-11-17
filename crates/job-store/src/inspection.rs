//! Read-only installed-schema check for the offline activation boundary.
use crate::Error;
use crate::database::{DatabaseValue, DbError, ExternalDatabaseConnection, compile_statement};
use lomcp_config::Database;
use rusqlite::OpenFlags;
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetadataSchemaInspection {
    pub backend: &'static str,
    /// None is permitted only for a missing SQLite database on first install.
    pub version: Option<i64>,
}

pub fn inspect_metadata_schema(
    database: &Database,
    workspace_root: &Path,
) -> Result<MetadataSchemaInspection, Error> {
    match database {
        Database::Sqlite {} => inspect_sqlite(workspace_root),
        Database::Postgresql(_) | Database::Mariadb(_) => inspect_external(database),
    }
}

fn inspect_sqlite(root: &Path) -> Result<MetadataSchemaInspection, Error> {
    let path = root.join("state/jobs.db");
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Runtime creates the state directory and DB together. A retained
            // directory without its DB indicates loss, not a fresh install.
            if std::fs::symlink_metadata(root.join("state")).is_ok() {
                return Err(Error::Corrupt);
            }
            return Ok(MetadataSchemaInspection {
                backend: "sqlite",
                version: None,
            });
        }
        Ok(metadata) if metadata.file_type().is_file() => (),
        _ => return Err(Error::Corrupt),
    }
    let connection = rusqlite::Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE
            | OpenFlags::SQLITE_OPEN_FULL_MUTEX,
    )?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    let app_id: i64 = connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if app_id != crate::store::APPLICATION_ID || !(1..=1000).contains(&version) {
        return Err(Error::Corrupt);
    }
    Ok(MetadataSchemaInspection {
        backend: "sqlite",
        version: Some(version),
    })
}

fn inspect_external(database: &Database) -> Result<MetadataSchemaInspection, Error> {
    let connection = ExternalDatabaseConnection::connect(database).map_err(DbError::from)?;
    let statement = compile_statement(
        connection.backend(),
        include_str!("../sql/portable/inspect_schema.sql"),
        0,
    )
    .map_err(|_| Error::Corrupt)?;
    let result = connection
        .query(&statement, Vec::new(), 2)
        .map_err(DbError::from)?;
    let [row] = result.rows.as_slice() else {
        return Err(Error::Corrupt);
    };
    let [DatabaseValue::Integer(version), DatabaseValue::Text(state)] = row.as_slice() else {
        return Err(Error::Corrupt);
    };
    if !(1..=1000).contains(version) || state.as_str() != "active" {
        return Err(Error::Corrupt);
    }
    Ok(MetadataSchemaInspection {
        backend: database.backend(),
        version: Some(*version),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::METADATA_SCHEMA_VERSION;

    #[test]
    fn sqlite_inspection_is_read_only_and_rejects_drift() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/jobs.db");
        assert_eq!(inspect_sqlite(root.path()).unwrap().version, None,);
        assert!(!path.exists());
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        assert!(inspect_sqlite(root.path()).is_err());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.pragma_update(None, "application_id", crate::store::APPLICATION_ID)
            .unwrap();
        db.pragma_update(None, "user_version", METADATA_SCHEMA_VERSION)
            .unwrap();
        assert_eq!(
            inspect_sqlite(root.path()).unwrap().version,
            Some(METADATA_SCHEMA_VERSION),
        );
        db.pragma_update(None, "user_version", METADATA_SCHEMA_VERSION - 1)
            .unwrap();
        assert_eq!(
            inspect_sqlite(root.path()).unwrap().version,
            Some(METADATA_SCHEMA_VERSION - 1),
        );
        db.pragma_update(None, "application_id", 0).unwrap();
        assert!(inspect_sqlite(root.path()).is_err());
    }
}
