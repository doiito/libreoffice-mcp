//! Database-adapter primitives shared by the production metadata backends.
//! This module does not authorize arbitrary SQL: callers still use the
//! reviewed statements in `sql/portable` or an explicit physical adapter.

mod deadline;
mod external;
mod facade;
mod ownership;
mod schema;
mod schema_queries;
pub(crate) use deadline::{
    MetadataDeadline, ShutdownDeadline, lock_with_shutdown as lock_metadata_mutex,
};
pub use external::{
    DatabaseValue, DatabaseValueKind, ExternalDatabaseConnection, ExternalDatabaseError,
    ExternalDatabaseHealth, ExternalQueryResult, ExternalTransaction,
};
pub use facade::DbError;
pub(crate) use facade::{
    Connection as MetadataConnection, DatabaseSession, OptionalExtension, Params as DatabaseParams,
    ParamsList, Row as DatabaseRow, Statement as MetadataStatement, ToDatabaseValue,
    Transaction as MetadataTransaction, TransactionBehavior as MetadataTransactionBehavior, params,
};
pub(crate) use ownership::{OwnerPermit, acquire as acquire_database_owner};
pub(crate) use schema::{initialize_external_schema, validate_external_schema};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DatabaseBackend {
    Sqlite,
    Postgresql,
    Mariadb,
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum DatabaseAdapterError {
    #[error("database statement is outside the reviewed single-statement subset")]
    InvalidStatement,
    #[error("database statement parameters do not match the reviewed contract")]
    InvalidParameters,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompiledStatement {
    sql: String,
    /// One-based logical parameter indexes in physical binding order. MariaDB
    /// repeats an index when a numbered logical parameter occurs more than once.
    physical_order: Vec<usize>,
    logical_parameter_count: usize,
}

impl CompiledStatement {
    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub fn physical_order(&self) -> &[usize] {
        &self.physical_order
    }

    pub fn logical_parameter_count(&self) -> usize {
        self.logical_parameter_count
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Quote {
    Single,
    Double,
    LineComment,
    BlockComment,
}

fn push_character(
    input: &str,
    output: &mut String,
    index: &mut usize,
) -> Result<(), DatabaseAdapterError> {
    let character = input[*index..]
        .chars()
        .next()
        .ok_or(DatabaseAdapterError::InvalidStatement)?;
    output.push(character);
    *index += character.len_utf8();
    Ok(())
}

/// Compile reviewed logical `?` or `?N` parameters for one backend.
///
/// Numbered and unnumbered styles cannot be mixed. Numbered parameters must be
/// dense from one through `logical_parameter_count`; this catches a drifted
/// statement before any value reaches a driver. A semicolon outside a quoted
/// region is rejected because production calls execute exactly one statement.
pub fn compile_statement(
    backend: DatabaseBackend,
    input: &str,
    logical_parameter_count: usize,
) -> Result<CompiledStatement, DatabaseAdapterError> {
    if input.is_empty() || input.len() > 64 * 1024 {
        return Err(DatabaseAdapterError::InvalidStatement);
    }
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len() + logical_parameter_count * 2);
    let mut occurrence_order = Vec::new();
    let mut used = vec![false; logical_parameter_count];
    let mut quote = None;
    let mut numbered = None;
    let mut next_bare = 1usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match quote {
            Some(Quote::Single) => {
                if bytes[index] == b'\'' {
                    output.push('\'');
                    if bytes.get(index + 1) == Some(&b'\'') {
                        output.push('\'');
                        index += 2;
                        continue;
                    }
                    quote = None;
                    index += 1;
                } else {
                    push_character(input, &mut output, &mut index)?;
                }
            }
            Some(Quote::Double) => {
                if bytes[index] == b'"' {
                    output.push('"');
                    if bytes.get(index + 1) == Some(&b'"') {
                        output.push('"');
                        index += 2;
                        continue;
                    }
                    quote = None;
                    index += 1;
                } else {
                    push_character(input, &mut output, &mut index)?;
                }
            }
            Some(Quote::LineComment) => {
                if bytes[index] == b'\n' {
                    output.push('\n');
                    quote = None;
                    index += 1;
                } else {
                    push_character(input, &mut output, &mut index)?;
                }
            }
            Some(Quote::BlockComment) => {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    output.push_str("*/");
                    index += 2;
                    quote = None;
                } else {
                    push_character(input, &mut output, &mut index)?;
                }
            }
            None => match bytes[index] {
                b'\'' => {
                    output.push('\'');
                    quote = Some(Quote::Single);
                    index += 1;
                }
                b'"' => {
                    output.push('"');
                    quote = Some(Quote::Double);
                    index += 1;
                }
                b'-' if bytes.get(index + 1) == Some(&b'-') => {
                    output.push_str("--");
                    quote = Some(Quote::LineComment);
                    index += 2;
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    output.push_str("/*");
                    quote = Some(Quote::BlockComment);
                    index += 2;
                }
                b';' => return Err(DatabaseAdapterError::InvalidStatement),
                b'?' => {
                    let start = index + 1;
                    let mut end = start;
                    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                        end += 1;
                    }
                    let is_numbered = end > start;
                    if numbered.is_some_and(|value| value != is_numbered) {
                        return Err(DatabaseAdapterError::InvalidParameters);
                    }
                    numbered = Some(is_numbered);
                    let parameter = if is_numbered {
                        let text = &input[start..end];
                        if text.starts_with('0') {
                            return Err(DatabaseAdapterError::InvalidParameters);
                        }
                        text.parse::<usize>()
                            .map_err(|_| DatabaseAdapterError::InvalidParameters)?
                    } else {
                        let current = next_bare;
                        next_bare = next_bare
                            .checked_add(1)
                            .ok_or(DatabaseAdapterError::InvalidParameters)?;
                        current
                    };
                    if parameter == 0 || parameter > logical_parameter_count {
                        return Err(DatabaseAdapterError::InvalidParameters);
                    }
                    used[parameter - 1] = true;
                    occurrence_order.push(parameter);
                    match backend {
                        DatabaseBackend::Sqlite if is_numbered => {
                            output.push('?');
                            output.push_str(&parameter.to_string());
                        }
                        DatabaseBackend::Sqlite | DatabaseBackend::Mariadb => output.push('?'),
                        DatabaseBackend::Postgresql => {
                            output.push('$');
                            output.push_str(&parameter.to_string());
                        }
                    }
                    index = end;
                }
                byte if byte.is_ascii() => {
                    output.push(byte as char);
                    index += 1;
                }
                _ => {
                    push_character(input, &mut output, &mut index)?;
                }
            },
        }
    }
    let unterminated = matches!(
        quote,
        Some(Quote::Single | Quote::Double | Quote::BlockComment)
    );
    if unterminated || used.iter().any(|value| !value) {
        return Err(if unterminated {
            DatabaseAdapterError::InvalidStatement
        } else {
            DatabaseAdapterError::InvalidParameters
        });
    }
    let physical_order = match backend {
        DatabaseBackend::Mariadb => occurrence_order,
        DatabaseBackend::Sqlite | DatabaseBackend::Postgresql => {
            (1..=logical_parameter_count).collect()
        }
    };
    Ok(CompiledStatement {
        sql: output,
        physical_order,
        logical_parameter_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_parameters_are_compiled_without_touching_quoted_regions() {
        let source = "SELECT '?1',\"?2\",tenant FROM jobs -- ?3\nWHERE tenant=?1 AND key=?2 /* ?4 */ OR owner=?1";
        let postgres =
            compile_statement(DatabaseBackend::Postgresql, source, 2).expect("postgres plan");
        assert_eq!(
            postgres.sql(),
            "SELECT '?1',\"?2\",tenant FROM jobs -- ?3\nWHERE tenant=$1 AND key=$2 /* ?4 */ OR owner=$1"
        );
        assert_eq!(postgres.physical_order(), &[1, 2]);

        let mariadb = compile_statement(DatabaseBackend::Mariadb, source, 2).expect("mariadb plan");
        assert_eq!(
            mariadb.sql(),
            "SELECT '?1',\"?2\",tenant FROM jobs -- ?3\nWHERE tenant=? AND key=? /* ?4 */ OR owner=?"
        );
        assert_eq!(mariadb.physical_order(), &[1, 2, 1]);

        let sqlite = compile_statement(DatabaseBackend::Sqlite, source, 2).expect("sqlite plan");
        assert_eq!(sqlite.sql(), source);
        assert_eq!(sqlite.physical_order(), &[1, 2]);
    }

    #[test]
    fn bare_parameters_are_sequential_for_every_backend() {
        let source = "SELECT * FROM jobs WHERE tenant=? AND available_at<=?";
        assert_eq!(
            compile_statement(DatabaseBackend::Postgresql, source, 2)
                .unwrap()
                .sql(),
            "SELECT * FROM jobs WHERE tenant=$1 AND available_at<=$2"
        );
        for backend in [DatabaseBackend::Sqlite, DatabaseBackend::Mariadb] {
            let compiled = compile_statement(backend, source, 2).unwrap();
            assert_eq!(compiled.sql(), source);
            assert_eq!(compiled.physical_order(), &[1, 2]);
        }
    }

    #[test]
    fn invalid_or_ambiguous_statements_fail_closed() {
        for (source, count, expected) in [
            ("SELECT ?1,?", 2, DatabaseAdapterError::InvalidParameters),
            ("SELECT ?1,?3", 3, DatabaseAdapterError::InvalidParameters),
            ("SELECT ?0", 1, DatabaseAdapterError::InvalidParameters),
            ("SELECT ?01", 1, DatabaseAdapterError::InvalidParameters),
            ("SELECT ?2", 1, DatabaseAdapterError::InvalidParameters),
            ("SELECT 1", 1, DatabaseAdapterError::InvalidParameters),
            (
                "SELECT ?; DROP TABLE jobs",
                1,
                DatabaseAdapterError::InvalidStatement,
            ),
            (
                "SELECT '? FROM jobs WHERE id=?",
                1,
                DatabaseAdapterError::InvalidStatement,
            ),
            (
                "SELECT \"? FROM jobs WHERE id=?",
                1,
                DatabaseAdapterError::InvalidStatement,
            ),
            (
                "SELECT ? /* unfinished",
                1,
                DatabaseAdapterError::InvalidStatement,
            ),
        ] {
            assert_eq!(
                compile_statement(DatabaseBackend::Postgresql, source, count),
                Err(expected),
                "{source}"
            );
        }
    }

    #[test]
    fn utf8_and_escaped_quotes_preserve_exact_source_bytes() {
        let source = r#"SELECT '金额 ''?1''', "中文""?2" FROM t WHERE tenant=?1"#;
        let compiled = compile_statement(DatabaseBackend::Postgresql, source, 1).unwrap();
        assert_eq!(
            compiled.sql(),
            r#"SELECT '金额 ''?1''', "中文""?2" FROM t WHERE tenant=$1"#
        );
        assert_eq!(
            compile_statement(DatabaseBackend::Postgresql, "SELECT ? -- 中文 ?2", 1)
                .unwrap()
                .sql(),
            "SELECT $1 -- 中文 ?2"
        );
    }
}
