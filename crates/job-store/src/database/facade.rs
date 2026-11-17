use super::{
    CompiledStatement, DatabaseBackend, DatabaseValue, DatabaseValueKind,
    ExternalDatabaseConnection, ExternalDatabaseError, ExternalQueryResult, ExternalTransaction,
    OwnerPermit, compile_statement,
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransactionBehavior {
    Deferred,
    Immediate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DbError {
    #[error("database query returned no rows")]
    QueryReturnedNoRows,
    #[error("database value type does not match the reviewed contract")]
    TypeMismatch,
    #[error("database integer is outside the reviewed range")]
    IntegralValueOutOfRange,
    #[error("database operation is busy")]
    Busy,
    #[error("database constraint conflicts with the operation")]
    Conflict,
    #[error("database operation timed out")]
    Timeout,
    #[error("database schema or protocol is corrupt")]
    Corrupt,
    #[error("database is unavailable")]
    Unavailable,
}

impl DbError {
    pub(crate) fn integral_value_out_of_range() -> Self {
        Self::IntegralValueOutOfRange
    }
}

impl From<rusqlite::Error> for DbError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::QueryReturnedNoRows => Self::QueryReturnedNoRows,
            rusqlite::Error::IntegralValueOutOfRange(_, _)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::FromSqlConversionFailure(..) => Self::TypeMismatch,
            rusqlite::Error::SqliteFailure(code, _) => match code.code {
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                    Self::Busy
                }
                rusqlite::ErrorCode::ConstraintViolation => Self::Conflict,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase => {
                    Self::Corrupt
                }
                _ => Self::Unavailable,
            },
            _ => Self::Unavailable,
        }
    }
}

impl From<ExternalDatabaseError> for DbError {
    fn from(error: ExternalDatabaseError) -> Self {
        match error {
            ExternalDatabaseError::Timeout => Self::Timeout,
            ExternalDatabaseError::Conflict => Self::Conflict,
            ExternalDatabaseError::Serialization | ExternalDatabaseError::Deadlock => Self::Busy,
            ExternalDatabaseError::Corrupt | ExternalDatabaseError::Protocol => Self::Corrupt,
            ExternalDatabaseError::Configuration
            | ExternalDatabaseError::Authentication
            | ExternalDatabaseError::Unavailable
            | ExternalDatabaseError::Closed => Self::Unavailable,
        }
    }
}

pub(crate) enum Connection {
    Sqlite(rusqlite::Connection),
    External(OwnedExternalConnection),
}

pub(crate) struct OwnedExternalConnection {
    inner: ExternalDatabaseConnection,
    owner: Option<OwnerPermit>,
}

impl std::ops::Deref for OwnedExternalConnection {
    type Target = ExternalDatabaseConnection;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

fn business_transaction(
    connection: &OwnedExternalConnection,
) -> Result<ExternalTransaction<'_>, DbError> {
    let owner = connection.owner.as_ref().ok_or(DbError::Corrupt)?;
    let transaction = connection.inner.transaction()?;
    let singleton: i64 = query_row_external(
        &transaction,
        "SELECT singleton FROM store_config WHERE singleton=1 FOR UPDATE",
        Vec::new(),
        |row| row.get(0),
    )?;
    if singleton != 1 {
        return Err(DbError::Corrupt);
    }
    owner.validate(&transaction)?;
    Ok(transaction)
}

impl Connection {
    pub(crate) fn from_external(connection: ExternalDatabaseConnection) -> Self {
        Self::External(OwnedExternalConnection {
            inner: connection,
            owner: None,
        })
    }
    pub(crate) fn attach_owner(&mut self, owner: OwnerPermit) -> Result<(), DbError> {
        match self {
            Self::External(connection) if connection.owner.is_none() => {
                owner.check_alive()?;
                connection.owner = Some(owner);
                Ok(())
            }
            _ => Err(DbError::Corrupt),
        }
    }
    pub(crate) fn sqlite(&self) -> Result<&rusqlite::Connection, DbError> {
        match self {
            Self::Sqlite(connection) => Ok(connection),
            Self::External(_) => Err(DbError::Corrupt),
        }
    }
    pub(crate) fn backend(&self) -> DatabaseBackend {
        match self {
            Self::Sqlite(_) => DatabaseBackend::Sqlite,
            Self::External(connection) => connection.backend(),
        }
    }
    pub(crate) fn external_health(&self) -> Result<super::ExternalDatabaseHealth, DbError> {
        match self {
            Self::Sqlite(_) => Err(DbError::Corrupt),
            Self::External(connection) => {
                connection
                    .owner
                    .as_ref()
                    .ok_or(DbError::Corrupt)?
                    .check_alive()?;
                connection.health().map_err(Into::into)
            }
        }
    }
    pub(crate) fn transaction_with_behavior(
        &mut self,
        behavior: TransactionBehavior,
    ) -> Result<Transaction<'_>, DbError> {
        match self {
            Self::Sqlite(connection) => {
                let behavior = match behavior {
                    TransactionBehavior::Deferred => rusqlite::TransactionBehavior::Deferred,
                    TransactionBehavior::Immediate => rusqlite::TransactionBehavior::Immediate,
                };
                Ok(Transaction::Sqlite(
                    connection.transaction_with_behavior(behavior)?,
                ))
            }
            Self::External(connection) => {
                // Obtain the database-visible writer gate before establishing
                // any business snapshot. This is also required for callers of
                // the default transaction() method; a per-instance mutex does
                // not serialize independent JobStore connections.
                Ok(Transaction::External(business_transaction(connection)?))
            }
        }
    }
    pub(crate) fn transaction(&mut self) -> Result<Transaction<'_>, DbError> {
        self.transaction_with_behavior(TransactionBehavior::Deferred)
    }

    /// Only schema initialization under the database migration lock may use
    /// this entrypoint: an empty database has no store_config writer gate yet.
    pub(super) fn schema_transaction(&mut self) -> Result<Transaction<'_>, DbError> {
        match self {
            Self::External(connection) if connection.owner.is_none() => {
                Ok(Transaction::External(connection.transaction()?))
            }
            Self::External(_) => Err(DbError::Corrupt),
            Self::Sqlite(_) => Err(DbError::Corrupt),
        }
    }
}

pub(crate) enum Transaction<'connection> {
    Sqlite(rusqlite::Transaction<'connection>),
    External(ExternalTransaction<'connection>),
}

impl Transaction<'_> {
    pub(crate) fn commit(self) -> Result<(), DbError> {
        match self {
            Self::Sqlite(transaction) => transaction.commit().map_err(Into::into),
            Self::External(transaction) => transaction.commit().map_err(Into::into),
        }
    }
}

pub(crate) trait DatabaseSession {
    fn execute<P: Params>(&self, sql: &str, parameters: P) -> Result<usize, DbError>;
    fn query_row<P, T, F>(&self, sql: &str, parameters: P, map: F) -> Result<T, DbError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T, DbError>;
    fn prepare<'session>(&'session self, sql: &str) -> Result<Statement<'session>, DbError>;
}

impl DatabaseSession for Connection {
    fn execute<P: Params>(&self, sql: &str, parameters: P) -> Result<usize, DbError> {
        let values = parameters.values()?;
        match self {
            Self::Sqlite(connection) => execute_sqlite(connection, sql, &values),
            Self::External(connection) => {
                if connection.owner.is_none() {
                    return execute_external(&connection.inner, sql, values);
                }
                // Single-statement mutations participate in the same owner
                // handoff gate as compound writes, including startup recovery.
                let transaction = business_transaction(connection)?;
                let changed = execute_external(&transaction, sql, values)?;
                transaction.commit()?;
                Ok(changed)
            }
        }
    }
    fn query_row<P, T, F>(&self, sql: &str, parameters: P, map: F) -> Result<T, DbError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T, DbError>,
    {
        let values = parameters.values()?;
        match self {
            Self::Sqlite(connection) => query_row_sqlite(connection, sql, &values, map),
            Self::External(connection) => {
                if let Some(owner) = &connection.owner {
                    owner.check_alive()?;
                }
                query_row_external(&connection.inner, sql, values, map)
            }
        }
    }
    fn prepare<'session>(&'session self, sql: &str) -> Result<Statement<'session>, DbError> {
        match self {
            Self::Sqlite(connection) => Ok(Statement::Sqlite(connection.prepare(sql)?)),
            Self::External(connection) => {
                if let Some(owner) = &connection.owner {
                    owner.check_alive()?;
                }
                Ok(Statement::External {
                    session: ExternalSession::Connection(&connection.inner),
                    sql: sql.to_owned(),
                })
            }
        }
    }
}

impl DatabaseSession for Transaction<'_> {
    fn execute<P: Params>(&self, sql: &str, parameters: P) -> Result<usize, DbError> {
        let values = parameters.values()?;
        match self {
            Self::Sqlite(transaction) => execute_sqlite(transaction, sql, &values),
            Self::External(transaction) => execute_external(transaction, sql, values),
        }
    }
    fn query_row<P, T, F>(&self, sql: &str, parameters: P, map: F) -> Result<T, DbError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T, DbError>,
    {
        let values = parameters.values()?;
        match self {
            Self::Sqlite(transaction) => query_row_sqlite(transaction, sql, &values, map),
            Self::External(transaction) => query_row_external(transaction, sql, values, map),
        }
    }
    fn prepare<'session>(&'session self, sql: &str) -> Result<Statement<'session>, DbError> {
        match self {
            Self::Sqlite(transaction) => Ok(Statement::Sqlite(rusqlite::Connection::prepare(
                transaction,
                sql,
            )?)),
            Self::External(transaction) => Ok(Statement::External {
                session: ExternalSession::Transaction(transaction),
                sql: sql.to_owned(),
            }),
        }
    }
}

impl DatabaseSession for rusqlite::Connection {
    fn execute<P: Params>(&self, sql: &str, parameters: P) -> Result<usize, DbError> {
        let values = parameters.values()?;
        execute_sqlite(self, sql, &values)
    }
    fn query_row<P, T, F>(&self, sql: &str, parameters: P, map: F) -> Result<T, DbError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T, DbError>,
    {
        let values = parameters.values()?;
        query_row_sqlite(self, sql, &values, map)
    }
    fn prepare<'session>(&'session self, sql: &str) -> Result<Statement<'session>, DbError> {
        Ok(Statement::Sqlite(rusqlite::Connection::prepare(self, sql)?))
    }
}

impl DatabaseSession for rusqlite::Transaction<'_> {
    fn execute<P: Params>(&self, sql: &str, parameters: P) -> Result<usize, DbError> {
        let values = parameters.values()?;
        execute_sqlite(self, sql, &values)
    }
    fn query_row<P, T, F>(&self, sql: &str, parameters: P, map: F) -> Result<T, DbError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T, DbError>,
    {
        let values = parameters.values()?;
        query_row_sqlite(self, sql, &values, map)
    }
    fn prepare<'session>(&'session self, sql: &str) -> Result<Statement<'session>, DbError> {
        Ok(Statement::Sqlite(rusqlite::Connection::prepare(self, sql)?))
    }
}

trait ExternalExecutor {
    fn backend(&self) -> DatabaseBackend;
    fn execute(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
    ) -> Result<u64, ExternalDatabaseError>;
    fn query(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError>;
}

impl ExternalExecutor for ExternalDatabaseConnection {
    fn backend(&self) -> DatabaseBackend {
        self.backend()
    }
    fn execute(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
    ) -> Result<u64, ExternalDatabaseError> {
        self.execute(statement, values)
    }
    fn query(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError> {
        self.query(statement, values, max_rows)
    }
}

impl ExternalExecutor for ExternalTransaction<'_> {
    fn backend(&self) -> DatabaseBackend {
        self.backend()
    }
    fn execute(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
    ) -> Result<u64, ExternalDatabaseError> {
        self.execute(statement, values)
    }
    fn query(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError> {
        self.query(statement, values, max_rows)
    }
}

fn execute_sqlite(
    connection: &rusqlite::Connection,
    sql: &str,
    values: &[DatabaseValue],
) -> Result<usize, DbError> {
    let values = sqlite_values(values);
    connection
        .execute(sql, rusqlite::params_from_iter(values.iter()))
        .map_err(Into::into)
}

fn execute_external(
    connection: &impl ExternalExecutor,
    sql: &str,
    values: Vec<DatabaseValue>,
) -> Result<usize, DbError> {
    let statement =
        compile_statement(connection.backend(), sql, values.len()).map_err(|_| DbError::Corrupt)?;
    usize::try_from(connection.execute(&statement, values)?)
        .map_err(|_| DbError::IntegralValueOutOfRange)
}

fn query_row_sqlite<T>(
    connection: &rusqlite::Connection,
    sql: &str,
    values: &[DatabaseValue],
    map: impl FnOnce(&Row<'_>) -> Result<T, DbError>,
) -> Result<T, DbError> {
    let values = sqlite_values(values);
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
    let row = rows.next()?.ok_or(DbError::QueryReturnedNoRows)?;
    map(&Row::Sqlite(row))
}

fn query_row_external<T>(
    connection: &impl ExternalExecutor,
    sql: &str,
    values: Vec<DatabaseValue>,
    map: impl FnOnce(&Row<'_>) -> Result<T, DbError>,
) -> Result<T, DbError> {
    let statement =
        compile_statement(connection.backend(), sql, values.len()).map_err(|_| DbError::Corrupt)?;
    let result = connection.query(&statement, values, 2)?;
    let row = result.rows.first().ok_or(DbError::QueryReturnedNoRows)?;
    map(&Row::External(row))
}

pub(crate) enum ExternalSession<'session> {
    Connection(&'session ExternalDatabaseConnection),
    Transaction(&'session ExternalTransaction<'session>),
}

impl ExternalExecutor for ExternalSession<'_> {
    fn backend(&self) -> DatabaseBackend {
        match self {
            Self::Connection(value) => value.backend(),
            Self::Transaction(value) => value.backend(),
        }
    }
    fn execute(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
    ) -> Result<u64, ExternalDatabaseError> {
        match self {
            Self::Connection(value) => value.execute(statement, values),
            Self::Transaction(value) => value.execute(statement, values),
        }
    }
    fn query(
        &self,
        statement: &CompiledStatement,
        values: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError> {
        match self {
            Self::Connection(value) => value.query(statement, values, max_rows),
            Self::Transaction(value) => value.query(statement, values, max_rows),
        }
    }
}

pub(crate) enum Statement<'session> {
    Sqlite(rusqlite::Statement<'session>),
    External {
        session: ExternalSession<'session>,
        sql: String,
    },
}

impl Statement<'_> {
    pub(crate) fn query_map<P, T, F>(
        &mut self,
        parameters: P,
        mut map: F,
    ) -> Result<MappedRows<T>, DbError>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<T, DbError>,
    {
        let values = parameters.values()?;
        let mut output = Vec::new();
        match self {
            Self::Sqlite(statement) => {
                let values = sqlite_values(&values);
                let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
                while let Some(row) = rows.next()? {
                    output.push(map(&Row::Sqlite(row)));
                }
            }
            Self::External { session, sql } => {
                let statement = compile_statement(session.backend(), sql, values.len())
                    .map_err(|_| DbError::Corrupt)?;
                let result = session.query(&statement, values, 10_000)?;
                for row in &result.rows {
                    output.push(map(&Row::External(row)));
                }
            }
        }
        Ok(MappedRows(output.into_iter()))
    }

    pub(crate) fn query<P: Params>(&mut self, parameters: P) -> Result<Rows, DbError> {
        let values = parameters.values()?;
        let has_row = match self {
            Self::Sqlite(statement) => {
                let values = sqlite_values(&values);
                statement
                    .query(rusqlite::params_from_iter(values.iter()))?
                    .next()?
                    .is_some()
            }
            Self::External { session, sql } => {
                let statement = compile_statement(session.backend(), sql, values.len())
                    .map_err(|_| DbError::Corrupt)?;
                !session.query(&statement, values, 1)?.rows.is_empty()
            }
        };
        Ok(Rows {
            has_row,
            yielded: false,
        })
    }
}

pub(crate) struct MappedRows<T>(std::vec::IntoIter<Result<T, DbError>>);
impl<T> Iterator for MappedRows<T> {
    type Item = Result<T, DbError>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
}

pub(crate) struct Rows {
    has_row: bool,
    yielded: bool,
}
impl Rows {
    pub(crate) fn next(&mut self) -> Result<Option<()>, DbError> {
        if self.has_row && !self.yielded {
            self.yielded = true;
            Ok(Some(()))
        } else {
            Ok(None)
        }
    }
}

pub(crate) enum Row<'row> {
    Sqlite(&'row rusqlite::Row<'row>),
    External(&'row [DatabaseValue]),
}

impl Row<'_> {
    pub(crate) fn get<I: RowIndex, T: FromDatabaseValue>(&self, index: I) -> Result<T, DbError> {
        T::from_database_value(self.value(index.index())?)
    }
    pub(crate) fn get_ref<I: RowIndex>(&self, index: I) -> Result<ValueRef<'_>, DbError> {
        self.value(index.index())
    }
    fn value(&self, index: usize) -> Result<ValueRef<'_>, DbError> {
        match self {
            Self::Sqlite(row) => match row.get_ref(index)? {
                rusqlite::types::ValueRef::Null => Ok(ValueRef::Null),
                rusqlite::types::ValueRef::Integer(value) => Ok(ValueRef::Integer(value)),
                rusqlite::types::ValueRef::Real(value) => Ok(ValueRef::Real(value)),
                rusqlite::types::ValueRef::Text(value) => std::str::from_utf8(value)
                    .map(ValueRef::Text)
                    .map_err(|_| DbError::Corrupt),
                rusqlite::types::ValueRef::Blob(value) => Ok(ValueRef::Bytes(value)),
            },
            Self::External(row) => match row.get(index).ok_or(DbError::Corrupt)? {
                DatabaseValue::Null(_) => Ok(ValueRef::Null),
                DatabaseValue::Integer(value) => Ok(ValueRef::Integer(*value)),
                DatabaseValue::Boolean(value) => Ok(ValueRef::Boolean(*value)),
                DatabaseValue::Text(value) => Ok(ValueRef::Text(value)),
                DatabaseValue::Bytes(value) => Ok(ValueRef::Bytes(value)),
                DatabaseValue::Real(value) => Ok(ValueRef::Real(*value)),
            },
        }
    }
}

pub(crate) trait RowIndex {
    fn index(self) -> usize;
}
impl RowIndex for usize {
    fn index(self) -> usize {
        self
    }
}
impl RowIndex for i32 {
    fn index(self) -> usize {
        usize::try_from(self).unwrap_or(usize::MAX)
    }
}

pub(crate) enum ValueRef<'value> {
    Null,
    Integer(i64),
    Boolean(bool),
    Real(f64),
    Text(&'value str),
    Bytes(&'value [u8]),
}

impl ValueRef<'_> {
    pub(crate) fn as_blob(&self) -> Result<&[u8], DbError> {
        match self {
            Self::Bytes(value) => Ok(value),
            _ => Err(DbError::TypeMismatch),
        }
    }
    pub(crate) fn as_blob_or_null(&self) -> Result<Option<&[u8]>, DbError> {
        match self {
            Self::Null => Ok(None),
            Self::Bytes(value) => Ok(Some(value)),
            _ => Err(DbError::TypeMismatch),
        }
    }
}

pub(crate) trait FromDatabaseValue: Sized {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError>;
}

impl FromDatabaseValue for String {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
        match value {
            ValueRef::Text(value) => Ok(value.to_owned()),
            _ => Err(DbError::TypeMismatch),
        }
    }
}
impl FromDatabaseValue for Vec<u8> {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
        match value {
            ValueRef::Bytes(value) => Ok(value.to_vec()),
            _ => Err(DbError::TypeMismatch),
        }
    }
}
impl FromDatabaseValue for bool {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
        match value {
            ValueRef::Boolean(value) => Ok(value),
            ValueRef::Integer(0) => Ok(false),
            ValueRef::Integer(1) => Ok(true),
            _ => Err(DbError::TypeMismatch),
        }
    }
}
impl FromDatabaseValue for i64 {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
        match value {
            ValueRef::Integer(value) => Ok(value),
            _ => Err(DbError::TypeMismatch),
        }
    }
}
macro_rules! checked_integer {
    ($($kind:ty),+ $(,)?) => {
        $(
            impl FromDatabaseValue for $kind {
                fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
                    <$kind>::try_from(i64::from_database_value(value)?)
                        .map_err(|_| DbError::IntegralValueOutOfRange)
                }
            }
        )+
    };
}
checked_integer!(i32, u16, u32, u64, usize);
impl FromDatabaseValue for f64 {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
        match value {
            ValueRef::Real(value) => Ok(value),
            _ => Err(DbError::TypeMismatch),
        }
    }
}
impl<T: FromDatabaseValue> FromDatabaseValue for Option<T> {
    fn from_database_value(value: ValueRef<'_>) -> Result<Self, DbError> {
        match value {
            ValueRef::Null => Ok(None),
            other => T::from_database_value(other).map(Some),
        }
    }
}

pub(crate) trait ToDatabaseValue {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError>;
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Text
    }
}
impl<T: ToDatabaseValue + ?Sized> ToDatabaseValue for &T {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        (*self).to_database_value()
    }
    fn null_kind() -> DatabaseValueKind {
        T::null_kind()
    }
}
impl ToDatabaseValue for DatabaseValue {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(self.clone())
    }
}
impl ToDatabaseValue for str {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(DatabaseValue::from(self.to_owned()))
    }
}
impl ToDatabaseValue for String {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(DatabaseValue::from(self.clone()))
    }
}
impl ToDatabaseValue for [u8] {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(DatabaseValue::from(self.to_vec()))
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Bytes
    }
}
impl ToDatabaseValue for Vec<u8> {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(DatabaseValue::from(self.clone()))
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Bytes
    }
}
impl ToDatabaseValue for Zeroizing<Vec<u8>> {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(DatabaseValue::from(self.to_vec()))
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Bytes
    }
}
impl ToDatabaseValue for Zeroizing<String> {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        Ok(DatabaseValue::from(self.to_string()))
    }
}
impl ToDatabaseValue for bool {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        // Reviewed shared/core schemas encode flags as INTEGER CHECK(0,1).
        // PostgreSQL does not implicitly bind a native BOOLEAN to that column.
        // Native booleans remain available on the explicit raw transport API.
        Ok(DatabaseValue::Integer(i64::from(*self)))
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Integer
    }
}
macro_rules! parameter_integer {
    ($($kind:ty),+ $(,)?) => {
        $(
            impl ToDatabaseValue for $kind {
                fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
                    Ok(DatabaseValue::Integer(i64::from(*self)))
                }
                fn null_kind() -> DatabaseValueKind {
                    DatabaseValueKind::Integer
                }
            }
        )+
    };
}
parameter_integer!(i16, i32, i64, u16, u32);
impl ToDatabaseValue for usize {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        i64::try_from(*self)
            .map(DatabaseValue::Integer)
            .map_err(|_| DbError::IntegralValueOutOfRange)
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Integer
    }
}
impl ToDatabaseValue for u64 {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        i64::try_from(*self)
            .map(DatabaseValue::Integer)
            .map_err(|_| DbError::IntegralValueOutOfRange)
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Integer
    }
}
impl ToDatabaseValue for f64 {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        if self.is_finite() {
            Ok(DatabaseValue::Real(*self))
        } else {
            Err(DbError::TypeMismatch)
        }
    }
    fn null_kind() -> DatabaseValueKind {
        DatabaseValueKind::Real
    }
}
impl<T: ToDatabaseValue> ToDatabaseValue for Option<T> {
    fn to_database_value(&self) -> Result<DatabaseValue, DbError> {
        match self {
            Some(value) => value.to_database_value(),
            None => Ok(DatabaseValue::Null(T::null_kind())),
        }
    }
    fn null_kind() -> DatabaseValueKind {
        T::null_kind()
    }
}

pub(crate) trait Params {
    fn values(self) -> Result<Vec<DatabaseValue>, DbError>;
}

pub(crate) struct ParamsList(pub(crate) Vec<Result<DatabaseValue, DbError>>);
impl Params for ParamsList {
    fn values(self) -> Result<Vec<DatabaseValue>, DbError> {
        self.0.into_iter().collect()
    }
}
impl Params for [(); 0] {
    fn values(self) -> Result<Vec<DatabaseValue>, DbError> {
        Ok(Vec::new())
    }
}
macro_rules! array_params {
    ($($count:expr),+ $(,)?) => {
        $(
            impl<T: ToDatabaseValue> Params for [T; $count] {
                fn values(self) -> Result<Vec<DatabaseValue>, DbError> {
                    self.iter().map(ToDatabaseValue::to_database_value).collect()
                }
            }
        )+
    };
}
array_params!(1, 2, 3, 4, 5, 6, 7, 8);

macro_rules! params {
    () => {
        $crate::database::ParamsList(Vec::new())
    };
    ($($parameter:expr),+ $(,)?) => {
        $crate::database::ParamsList(vec![
            $($crate::database::ToDatabaseValue::to_database_value(&$parameter)),+
        ])
    };
}
pub(crate) use params;

pub(crate) trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>, DbError>;
}
impl<T> OptionalExtension<T> for Result<T, DbError> {
    fn optional(self) -> Result<Option<T>, DbError> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(DbError::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn sqlite_values(values: &[DatabaseValue]) -> Vec<rusqlite::types::Value> {
    values
        .iter()
        .map(|value| match value {
            DatabaseValue::Null(_) => rusqlite::types::Value::Null,
            DatabaseValue::Integer(value) => rusqlite::types::Value::Integer(*value),
            DatabaseValue::Boolean(value) => {
                rusqlite::types::Value::Integer(if *value { 1 } else { 0 })
            }
            DatabaseValue::Text(value) => rusqlite::types::Value::Text(value.to_string()),
            DatabaseValue::Bytes(value) => rusqlite::types::Value::Blob(value.to_vec()),
            DatabaseValue::Real(value) => rusqlite::types::Value::Real(*value),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_flags_bind_as_reviewed_integer_columns_including_typed_null() {
        for (flag, expected) in [(false, 0), (true, 1)] {
            assert!(
                matches!(flag.to_database_value().unwrap(), DatabaseValue::Integer(value) if value == expected)
            );
        }
        assert!(matches!(
            Option::<bool>::None.to_database_value().unwrap(),
            DatabaseValue::Null(DatabaseValueKind::Integer)
        ));
        assert!(matches!(
            DatabaseValue::Boolean(true).to_database_value().unwrap(),
            DatabaseValue::Boolean(true)
        ));
    }

    #[test]
    fn sqlite_facade_preserves_parameter_row_optional_and_transaction_semantics() {
        let raw = rusqlite::Connection::open_in_memory().unwrap();
        raw.execute_batch(
            "CREATE TABLE values_test(id INTEGER PRIMARY KEY, body TEXT, payload BLOB)",
        )
        .unwrap();
        let mut connection = Connection::Sqlite(raw);
        connection
            .execute(
                "INSERT INTO values_test(id,body,payload) VALUES(?1,?2,?3)",
                params![1_i64, "value", vec![1_u8, 2]],
            )
            .unwrap();
        let row = connection
            .query_row(
                "SELECT id,body,payload FROM values_test WHERE id=?1",
                [1_i64],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row, (1, "value".to_owned(), vec![1, 2]));
        let missing = connection
            .query_row("SELECT id FROM values_test WHERE id=?1", [2_i64], |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .unwrap();
        assert_eq!(missing, None);
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        transaction
            .execute(
                "INSERT INTO values_test(id,body,payload) VALUES(?1,?2,?3)",
                params![2_i64, "committed", vec![3_u8]],
            )
            .unwrap();
        transaction.commit().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM values_test", params![], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap(),
            2
        );
    }
}
