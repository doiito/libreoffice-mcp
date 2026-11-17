use super::{CompiledStatement, DatabaseBackend};
use futures_util::TryStreamExt;
use log::LevelFilter;
use lomcp_config::{Database, DatabaseTls};
use lomcp_workspace::IoBudget;
use rust_decimal::Decimal;
use sqlx_core::{
    column::Column,
    connection::{ConnectOptions, Connection},
    error::Error as SqlxError,
    executor::Executor,
    query::{Query, query},
    row::Row,
    type_info::TypeInfo,
    value::ValueRef,
};
use sqlx_mysql::{
    MySql, MySqlArguments, MySqlConnectOptions, MySqlConnection, MySqlRow, MySqlSslMode,
};
use sqlx_postgres::{PgArguments, PgConnectOptions, PgConnection, PgRow, PgSslMode, Postgres};
use std::{
    sync::{Arc, Mutex, MutexGuard, mpsc},
    thread::JoinHandle,
    time::Duration,
};
use zeroize::Zeroizing;

const MAX_ROWS: usize = 10_000;
const MAX_CA_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DatabaseValueKind {
    Integer,
    Boolean,
    Text,
    Bytes,
    Real,
}

/// The intentionally small value set shared by reviewed metadata statements.
/// Text and binary allocations are zeroized because some audit statements
/// carry private prompts, receipts, or final values.
pub enum DatabaseValue {
    Null(DatabaseValueKind),
    Integer(i64),
    Boolean(bool),
    Text(Zeroizing<String>),
    Bytes(Zeroizing<Vec<u8>>),
    Real(f64),
}

impl Clone for DatabaseValue {
    fn clone(&self) -> Self {
        match self {
            Self::Null(kind) => Self::Null(*kind),
            Self::Integer(value) => Self::Integer(*value),
            Self::Boolean(value) => Self::Boolean(*value),
            Self::Text(value) => Self::Text(Zeroizing::new(value.to_string())),
            Self::Bytes(value) => Self::Bytes(Zeroizing::new(value.to_vec())),
            Self::Real(value) => Self::Real(*value),
        }
    }
}

impl std::fmt::Debug for DatabaseValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Null(kind) => formatter.debug_tuple("Null").field(kind).finish(),
            Self::Integer(_) => formatter.write_str("Integer([REDACTED])"),
            Self::Boolean(_) => formatter.write_str("Boolean([REDACTED])"),
            Self::Text(value) => formatter
                .debug_struct("Text")
                .field("bytes", &value.len())
                .finish(),
            Self::Bytes(value) => formatter
                .debug_struct("Bytes")
                .field("bytes", &value.len())
                .finish(),
            Self::Real(_) => formatter.write_str("Real([REDACTED])"),
        }
    }
}

impl From<i64> for DatabaseValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}
impl From<bool> for DatabaseValue {
    fn from(value: bool) -> Self {
        Self::Boolean(value)
    }
}
impl From<String> for DatabaseValue {
    fn from(value: String) -> Self {
        Self::Text(Zeroizing::new(value))
    }
}
impl From<Vec<u8>> for DatabaseValue {
    fn from(value: Vec<u8>) -> Self {
        Self::Bytes(Zeroizing::new(value))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ExternalDatabaseError {
    #[error("external database configuration is invalid")]
    Configuration,
    #[error("external database authentication failed")]
    Authentication,
    #[error("external database operation timed out")]
    Timeout,
    #[error("external database is unavailable")]
    Unavailable,
    #[error("external database constraint conflict")]
    Conflict,
    #[error("external database transaction must be retried")]
    Serialization,
    #[error("external database transaction deadlocked")]
    Deadlock,
    #[error("external database schema or row is corrupt")]
    Corrupt,
    #[error("external database protocol contract failed")]
    Protocol,
    #[error("external database connection is closed")]
    Closed,
}

pub struct ExternalQueryResult {
    pub affected_rows: u64,
    pub rows: Vec<Vec<DatabaseValue>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExternalDatabaseHealth {
    pub backend: DatabaseBackend,
    pub writable: bool,
}

struct ConnectionPlan {
    backend: DatabaseBackend,
    host: String,
    port: u16,
    database: String,
    username: Zeroizing<String>,
    password: Zeroizing<String>,
    tls: DatabaseTls,
    ca: Option<Zeroizing<Vec<u8>>>,
    connect_timeout: Duration,
    statement_timeout: Duration,
}

enum Command {
    Query {
        sql: String,
        parameters: Vec<DatabaseValue>,
        max_rows: usize,
        budget: Vec<IoBudget>,
        reply: mpsc::SyncSender<Result<ExternalQueryResult, ExternalDatabaseError>>,
    },
    Control {
        operation: Control,
        budget: Vec<IoBudget>,
        timeout: Duration,
        reply: mpsc::SyncSender<Result<(), ExternalDatabaseError>>,
    },
    Shutdown,
}

#[derive(Clone, Copy)]
enum Control {
    Begin,
    Commit,
    Rollback,
}

/// Synchronous facade over a dedicated async SQLx connection thread. The
/// service's metadata API is deliberately synchronous and normally runs in
/// its bounded blocking executor; owning the Tokio runtime on this thread
/// also makes startup safe when the caller already runs inside Tokio.
pub struct ExternalDatabaseConnection {
    backend: DatabaseBackend,
    sender: mpsc::SyncSender<Command>,
    thread: Mutex<Option<JoinHandle<()>>>,
    operation: Mutex<()>,
    statement_timeout: Duration,
    shutdown: Arc<super::ShutdownDeadline>,
}

impl std::fmt::Debug for ExternalDatabaseConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExternalDatabaseConnection")
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

impl ExternalDatabaseConnection {
    pub fn connect(database: &Database) -> Result<Self, ExternalDatabaseError> {
        Self::connect_owned(database, Arc::new(super::ShutdownDeadline::default()))
    }

    pub(crate) fn connect_owned(
        database: &Database,
        shutdown: Arc<super::ShutdownDeadline>,
    ) -> Result<Self, ExternalDatabaseError> {
        super::deadline::check()?;
        let (backend, config) = match database {
            Database::Sqlite {} => return Err(ExternalDatabaseError::Configuration),
            Database::Postgresql(config) => (DatabaseBackend::Postgresql, config),
            Database::Mariadb(config) => (DatabaseBackend::Mariadb, config),
        };
        let credentials = config
            .load_credentials()
            .map_err(|_| ExternalDatabaseError::Configuration)?;
        let ca = config
            .ca_file
            .as_ref()
            .map(|path| {
                lomcp_workspace::read_readonly_file(path, MAX_CA_BYTES)
                    .map_err(|_| ExternalDatabaseError::Configuration)
            })
            .transpose()?;
        let plan = ConnectionPlan {
            backend,
            host: config.host.clone(),
            port: config.port,
            database: config.database.clone(),
            username: Zeroizing::new(credentials.username().to_owned()),
            password: Zeroizing::new(credentials.password().to_owned()),
            tls: config.tls,
            ca,
            connect_timeout: Duration::from_secs(config.connect_timeout_secs),
            statement_timeout: Duration::from_secs(config.statement_timeout_secs),
        };
        let connect_timeout = plan.connect_timeout;
        let statement_timeout = plan.statement_timeout;
        let budget = super::deadline::current();
        let worker_shutdown = shutdown.clone();
        let (sender, receiver) = mpsc::sync_channel(32);
        let (started, startup) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name(format!("lomcp-db-{}", database.backend()))
            .spawn(move || worker(plan, receiver, started, budget, worker_shutdown))
            .map_err(|_| ExternalDatabaseError::Unavailable)?;
        match startup.recv_timeout(
            connect_timeout
                .max(Duration::from_secs(1))
                .saturating_add(Duration::from_secs(1)),
        ) {
            Ok(Ok(())) => Ok(Self {
                backend,
                sender,
                thread: Mutex::new(Some(thread)),
                operation: Mutex::new(()),
                statement_timeout,
                shutdown,
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                drop(sender);
                let _ = thread.join();
                Err(ExternalDatabaseError::Timeout)
            }
        }
    }

    pub fn backend(&self) -> DatabaseBackend {
        self.backend
    }

    pub fn execute(
        &self,
        statement: &CompiledStatement,
        parameters: Vec<DatabaseValue>,
    ) -> Result<u64, ExternalDatabaseError> {
        let _operation =
            super::deadline::lock_with_shutdown(&self.operation, Some(&self.shutdown))?;
        self.request_unlocked(statement, parameters, 0)
            .map(|result| result.affected_rows)
    }

    pub fn query(
        &self,
        statement: &CompiledStatement,
        parameters: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError> {
        if !(1..=MAX_ROWS).contains(&max_rows) {
            return Err(ExternalDatabaseError::Configuration);
        }
        let _operation =
            super::deadline::lock_with_shutdown(&self.operation, Some(&self.shutdown))?;
        self.request_unlocked(statement, parameters, max_rows)
    }

    pub fn transaction(&self) -> Result<ExternalTransaction<'_>, ExternalDatabaseError> {
        let operation = super::deadline::lock_with_shutdown(&self.operation, Some(&self.shutdown))?;
        self.control_unlocked(Control::Begin)?;
        Ok(ExternalTransaction {
            connection: self,
            _operation: operation,
            completed: false,
        })
    }

    pub fn health(&self) -> Result<ExternalDatabaseHealth, ExternalDatabaseError> {
        let statement = super::compile_statement(self.backend, "SELECT 1", 0)
            .map_err(|_| ExternalDatabaseError::Protocol)?;
        let result = self.query(&statement, Vec::new(), 1)?;
        if result.rows.len() != 1
            || result.rows[0].len() != 1
            || !matches!(result.rows[0][0], DatabaseValue::Integer(1))
        {
            return Err(ExternalDatabaseError::Protocol);
        }
        Ok(ExternalDatabaseHealth {
            backend: self.backend,
            writable: true,
        })
    }

    fn request_unlocked(
        &self,
        statement: &CompiledStatement,
        parameters: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError> {
        super::deadline::check()?;
        if statement.logical_parameter_count() != parameters.len() {
            return Err(ExternalDatabaseError::Configuration);
        }
        let physical = statement
            .physical_order()
            .iter()
            .map(|index| {
                parameters
                    .get(index - 1)
                    .cloned()
                    .ok_or(ExternalDatabaseError::Configuration)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (reply, response) = mpsc::sync_channel(1);
        self.sender
            .send(Command::Query {
                sql: statement.sql().to_owned(),
                parameters: physical,
                max_rows,
                budget: super::deadline::current(),
                reply,
            })
            .map_err(|_| ExternalDatabaseError::Closed)?;
        response
            .recv_timeout(
                self.statement_timeout
                    .saturating_add(Duration::from_secs(1)),
            )
            .map_err(receive_error)?
    }

    fn control_unlocked(&self, operation: Control) -> Result<(), ExternalDatabaseError> {
        super::deadline::check()?;
        self.control_request(
            operation,
            super::deadline::current(),
            self.statement_timeout,
        )
    }

    fn control_request(
        &self,
        operation: Control,
        budget: Vec<IoBudget>,
        timeout: Duration,
    ) -> Result<(), ExternalDatabaseError> {
        let (reply, response) = mpsc::sync_channel(1);
        self.sender
            .send(Command::Control {
                operation,
                budget,
                timeout,
                reply,
            })
            .map_err(|_| ExternalDatabaseError::Closed)?;
        response
            .recv_timeout(timeout.saturating_add(Duration::from_secs(1)))
            .map_err(receive_error)?
    }
}

pub struct ExternalTransaction<'connection> {
    connection: &'connection ExternalDatabaseConnection,
    _operation: MutexGuard<'connection, ()>,
    completed: bool,
}

impl ExternalTransaction<'_> {
    pub fn backend(&self) -> DatabaseBackend {
        self.connection.backend
    }

    pub fn execute(
        &self,
        statement: &CompiledStatement,
        parameters: Vec<DatabaseValue>,
    ) -> Result<u64, ExternalDatabaseError> {
        self.connection
            .request_unlocked(statement, parameters, 0)
            .map(|result| result.affected_rows)
    }

    pub fn query(
        &self,
        statement: &CompiledStatement,
        parameters: Vec<DatabaseValue>,
        max_rows: usize,
    ) -> Result<ExternalQueryResult, ExternalDatabaseError> {
        if !(1..=MAX_ROWS).contains(&max_rows) {
            return Err(ExternalDatabaseError::Configuration);
        }
        self.connection
            .request_unlocked(statement, parameters, max_rows)
    }

    pub fn commit(mut self) -> Result<(), ExternalDatabaseError> {
        self.connection.control_unlocked(Control::Commit)?;
        self.completed = true;
        Ok(())
    }

    pub fn rollback(mut self) -> Result<(), ExternalDatabaseError> {
        self.connection.control_unlocked(Control::Rollback)?;
        self.completed = true;
        Ok(())
    }
}

impl Drop for ExternalTransaction<'_> {
    fn drop(&mut self) {
        if !self.completed {
            // Release an open transaction even after its operation budget has
            // expired. This cleanup gets one short grace period, never a fresh
            // business deadline; failure closes the worker connection.
            let _ = self.connection.control_request(
                Control::Rollback,
                Vec::new(),
                Duration::from_millis(500),
            );
        }
    }
}

impl Drop for ExternalDatabaseConnection {
    fn drop(&mut self) {
        let _ = self.sender.send(Command::Shutdown);
        if let Ok(thread) = self.thread.get_mut()
            && let Some(thread) = thread.take()
        {
            let _ = thread.join();
        }
    }
}

enum Driver {
    Postgresql(PgConnection),
    Mariadb(MySqlConnection),
}

fn worker(
    plan: ConnectionPlan,
    receiver: mpsc::Receiver<Command>,
    started: mpsc::SyncSender<Result<(), ExternalDatabaseError>>,
    budget: Vec<IoBudget>,
    shutdown: Arc<super::ShutdownDeadline>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            let _ = started.send(Err(ExternalDatabaseError::Unavailable));
            return;
        }
    };
    let statement_timeout = plan.statement_timeout;
    let connect_timeout = plan.connect_timeout;
    // Include all session initialization in the same startup deadline. A
    // successful handshake must not turn SET/session replies into an unbounded
    // wait when the peer stops responding immediately after authentication.
    let mut driver = match runtime.block_on(super::deadline::bounded(
        connect_timeout,
        budget,
        Some(&shutdown),
        connect(plan),
    )) {
        Ok(driver) => driver,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    if started.send(Ok(())).is_err() {
        return;
    }
    for command in receiver {
        match command {
            Command::Shutdown => break,
            Command::Query {
                sql,
                parameters,
                max_rows,
                budget,
                reply,
            } => {
                let operation = runtime.block_on(super::deadline::bounded(
                    statement_timeout,
                    budget,
                    Some(&shutdown),
                    run_query(&mut driver, &sql, &parameters, max_rows),
                ));
                let unusable = operation
                    .as_ref()
                    .is_err_and(|error| connection_unusable(*error));
                let _ = reply.send(operation);
                // A dropped SQL future can leave protocol state ambiguous. Fail
                // the connection closed instead of reusing it after timeout.
                if unusable {
                    break;
                }
            }
            Command::Control {
                operation,
                budget,
                timeout,
                reply,
            } => {
                let result = runtime.block_on(super::deadline::bounded(
                    timeout,
                    budget,
                    Some(&shutdown),
                    run_control(&mut driver, operation),
                ));
                let unusable = result.as_ref().is_err_and(|error| {
                    matches!(operation, Control::Commit) || connection_unusable(*error)
                });
                let _ = reply.send(result);
                if unusable {
                    break;
                }
            }
        }
    }
    let _ = runtime.block_on(async move {
        // Dropping the timed-out close future drops its owned socket. Do not
        // let a broken peer indefinitely hold the worker's destructor/join.
        tokio::time::timeout(Duration::from_millis(500), async move {
            match driver {
                Driver::Postgresql(connection) => connection.close().await,
                Driver::Mariadb(connection) => connection.close().await,
            }
        })
        .await
    });
}

fn connection_unusable(error: ExternalDatabaseError) -> bool {
    !matches!(
        error,
        ExternalDatabaseError::Conflict
            | ExternalDatabaseError::Serialization
            | ExternalDatabaseError::Deadlock
            | ExternalDatabaseError::Configuration
    )
}

fn receive_error(error: mpsc::RecvTimeoutError) -> ExternalDatabaseError {
    match error {
        mpsc::RecvTimeoutError::Timeout => ExternalDatabaseError::Timeout,
        mpsc::RecvTimeoutError::Disconnected => ExternalDatabaseError::Closed,
    }
}

async fn run_control(driver: &mut Driver, operation: Control) -> Result<(), ExternalDatabaseError> {
    let sql = match operation {
        Control::Begin => "BEGIN",
        Control::Commit => "COMMIT",
        Control::Rollback => "ROLLBACK",
    };
    match driver {
        Driver::Postgresql(connection) => connection.execute(sql).await.map(|_| ()),
        Driver::Mariadb(connection) => connection.execute(sql).await.map(|_| ()),
    }
    .map_err(|error| classify(&error))
}

async fn connect(plan: ConnectionPlan) -> Result<Driver, ExternalDatabaseError> {
    match plan.backend {
        DatabaseBackend::Sqlite => Err(ExternalDatabaseError::Configuration),
        DatabaseBackend::Postgresql => {
            let mut options = PgConnectOptions::new()
                .host(&plan.host)
                .port(plan.port)
                .username(&plan.username)
                .password(&plan.password)
                .database(&plan.database)
                .application_name("lomcp")
                .ssl_mode(match plan.tls {
                    DatabaseTls::VerifyFull => PgSslMode::VerifyFull,
                    DatabaseTls::Disable => PgSslMode::Disable,
                })
                .log_statements(LevelFilter::Off);
            if let Some(ca) = plan.ca {
                options = options.ssl_root_cert_from_pem(ca.to_vec());
            }
            let mut connection = tokio::time::timeout(plan.connect_timeout, options.connect())
                .await
                .map_err(|_| ExternalDatabaseError::Timeout)?
                .map_err(|error| classify(&error))?;
            let timeout = format!("{}ms", plan.statement_timeout.as_millis());
            query::<Postgres>("SELECT set_config('statement_timeout',$1,false)")
                .bind(timeout)
                .execute(&mut connection)
                .await
                .map_err(|error| classify(&error))?;
            connection
                .execute("SET TIME ZONE 'UTC'")
                .await
                .map_err(|error| classify(&error))?;
            connection
                .execute("SET search_path = public, pg_catalog")
                .await
                .map_err(|error| classify(&error))?;
            Ok(Driver::Postgresql(connection))
        }
        DatabaseBackend::Mariadb => {
            let mut options = MySqlConnectOptions::new()
                .host(&plan.host)
                .port(plan.port)
                .username(&plan.username)
                .password(&plan.password)
                .database(&plan.database)
                .charset("utf8mb4")
                // SQLx's handshake catalog does not include MariaDB's
                // utf8mb4_nopad_bin identifier. Negotiate the reviewed binary
                // superset, then switch the session explicitly below.
                .collation("utf8mb4_bin")
                .ssl_mode(match plan.tls {
                    DatabaseTls::VerifyFull => MySqlSslMode::VerifyIdentity,
                    DatabaseTls::Disable => MySqlSslMode::Disabled,
                })
                .log_statements(LevelFilter::Off);
            if let Some(ca) = plan.ca {
                options = options.ssl_ca_from_pem(ca.to_vec());
            }
            let mut connection = tokio::time::timeout(plan.connect_timeout, options.connect())
                .await
                .map_err(|_| ExternalDatabaseError::Timeout)?
                .map_err(|error| classify(&error))?;
            query::<MySql>("SET SESSION max_statement_time = ?")
                .bind(plan.statement_timeout.as_secs_f64())
                .execute(&mut connection)
                .await
                .map_err(|error| classify(&error))?;
            connection
                .execute("SET SESSION time_zone = '+00:00'")
                .await
                .map_err(|error| classify(&error))?;
            connection
                .execute("SET NAMES utf8mb4 COLLATE utf8mb4_nopad_bin")
                .await
                .map_err(|error| classify(&error))?;
            connection
                .execute("SET SESSION sql_mode = 'ANSI_QUOTES,STRICT_ALL_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION'")
                .await
                .map_err(|error| classify(&error))?;
            Ok(Driver::Mariadb(connection))
        }
    }
}

async fn run_query(
    driver: &mut Driver,
    sql: &str,
    parameters: &[DatabaseValue],
    max_rows: usize,
) -> Result<ExternalQueryResult, ExternalDatabaseError> {
    match driver {
        Driver::Postgresql(connection) => {
            if max_rows == 0 {
                let result = bind_postgresql(sql, parameters)
                    .execute(connection)
                    .await
                    .map_err(|error| classify(&error))?;
                return Ok(ExternalQueryResult {
                    affected_rows: result.rows_affected(),
                    rows: Vec::new(),
                });
            }
            let mut stream = bind_postgresql(sql, parameters).fetch(connection);
            let mut rows = Vec::new();
            while let Some(row) = stream.try_next().await.map_err(|error| classify(&error))? {
                if rows.len() == max_rows {
                    return Err(ExternalDatabaseError::Corrupt);
                }
                rows.push(decode_postgresql(&row)?);
            }
            Ok(ExternalQueryResult {
                affected_rows: 0,
                rows,
            })
        }
        Driver::Mariadb(connection) => {
            if max_rows == 0 {
                let result = bind_mariadb(sql, parameters)
                    .execute(connection)
                    .await
                    .map_err(|error| classify(&error))?;
                return Ok(ExternalQueryResult {
                    affected_rows: result.rows_affected(),
                    rows: Vec::new(),
                });
            }
            let mut stream = bind_mariadb(sql, parameters).fetch(connection);
            let mut rows = Vec::new();
            while let Some(row) = stream.try_next().await.map_err(|error| classify(&error))? {
                if rows.len() == max_rows {
                    return Err(ExternalDatabaseError::Corrupt);
                }
                rows.push(decode_mariadb(&row)?);
            }
            Ok(ExternalQueryResult {
                affected_rows: 0,
                rows,
            })
        }
    }
}

fn bind_postgresql<'query>(
    sql: &'query str,
    parameters: &'query [DatabaseValue],
) -> Query<'query, Postgres, PgArguments> {
    let mut query = query::<Postgres>(sql);
    for value in parameters {
        query = match value {
            DatabaseValue::Null(DatabaseValueKind::Integer) => query.bind(Option::<i64>::None),
            DatabaseValue::Null(DatabaseValueKind::Boolean) => query.bind(Option::<bool>::None),
            DatabaseValue::Null(DatabaseValueKind::Text) => query.bind(Option::<&str>::None),
            DatabaseValue::Null(DatabaseValueKind::Bytes) => query.bind(Option::<&[u8]>::None),
            DatabaseValue::Null(DatabaseValueKind::Real) => query.bind(Option::<f64>::None),
            DatabaseValue::Integer(value) => query.bind(*value),
            DatabaseValue::Boolean(value) => query.bind(*value),
            DatabaseValue::Text(value) => query.bind(value.as_str()),
            DatabaseValue::Bytes(value) => query.bind(value.as_slice()),
            DatabaseValue::Real(value) => query.bind(*value),
        };
    }
    query
}

fn bind_mariadb<'query>(
    sql: &'query str,
    parameters: &'query [DatabaseValue],
) -> Query<'query, MySql, MySqlArguments> {
    let mut query = query::<MySql>(sql);
    for value in parameters {
        query = match value {
            DatabaseValue::Null(DatabaseValueKind::Integer) => query.bind(Option::<i64>::None),
            DatabaseValue::Null(DatabaseValueKind::Boolean) => query.bind(Option::<bool>::None),
            DatabaseValue::Null(DatabaseValueKind::Text) => query.bind(Option::<&str>::None),
            DatabaseValue::Null(DatabaseValueKind::Bytes) => query.bind(Option::<&[u8]>::None),
            DatabaseValue::Null(DatabaseValueKind::Real) => query.bind(Option::<f64>::None),
            DatabaseValue::Integer(value) => query.bind(*value),
            DatabaseValue::Boolean(value) => query.bind(*value),
            DatabaseValue::Text(value) => query.bind(value.as_str()),
            DatabaseValue::Bytes(value) => query.bind(value.as_slice()),
            DatabaseValue::Real(value) => query.bind(*value),
        };
    }
    query
}

fn decode_postgresql(row: &PgRow) -> Result<Vec<DatabaseValue>, ExternalDatabaseError> {
    (0..row.columns().len())
        .map(|column| decode_postgresql_value(row, column))
        .collect()
}

fn decode_postgresql_value(
    row: &PgRow,
    column: usize,
) -> Result<DatabaseValue, ExternalDatabaseError> {
    let raw = row
        .try_get_raw(column)
        .map_err(|_| ExternalDatabaseError::Corrupt)?;
    if raw.is_null() {
        return Ok(DatabaseValue::Null(DatabaseValueKind::Text));
    }
    let name = row.columns()[column].type_info().name();
    match name {
        "BOOLEAN" => row.try_get::<bool, _>(column).map(DatabaseValue::Boolean),
        "BOOL" => row.try_get::<bool, _>(column).map(DatabaseValue::Boolean),
        "INT2" => row
            .try_get::<i16, _>(column)
            .map(|value| DatabaseValue::Integer(i64::from(value))),
        "INT4" => row
            .try_get::<i32, _>(column)
            .map(|value| DatabaseValue::Integer(i64::from(value))),
        "INT8" => row.try_get::<i64, _>(column).map(DatabaseValue::Integer),
        "NUMERIC" => row.try_get::<Decimal, _>(column).and_then(|value| {
            if value.scale() != 0 {
                return Err(SqlxError::ColumnDecode {
                    index: column.to_string(),
                    source: "non-integral metadata numeric".into(),
                });
            }
            i64::try_from(value.mantissa())
                .map(DatabaseValue::Integer)
                .map_err(|error| SqlxError::ColumnDecode {
                    index: column.to_string(),
                    source: Box::new(error),
                })
        }),
        "FLOAT4" => row
            .try_get::<f32, _>(column)
            .map(|value| DatabaseValue::Real(f64::from(value))),
        "FLOAT8" => row.try_get::<f64, _>(column).map(DatabaseValue::Real),
        "BYTEA" => row
            .try_get::<Vec<u8>, _>(column)
            .map(|value| DatabaseValue::Bytes(Zeroizing::new(value))),
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" => row
            .try_get::<String, _>(column)
            .map(|value| DatabaseValue::Text(Zeroizing::new(value))),
        _ => return Err(ExternalDatabaseError::Corrupt),
    }
    .map_err(|_| ExternalDatabaseError::Corrupt)
}

fn decode_mariadb(row: &MySqlRow) -> Result<Vec<DatabaseValue>, ExternalDatabaseError> {
    (0..row.columns().len())
        .map(|column| decode_mariadb_value(row, column))
        .collect()
}

fn decode_mariadb_value(
    row: &MySqlRow,
    column: usize,
) -> Result<DatabaseValue, ExternalDatabaseError> {
    let raw = row
        .try_get_raw(column)
        .map_err(|_| ExternalDatabaseError::Corrupt)?;
    if raw.is_null() {
        return Ok(DatabaseValue::Null(DatabaseValueKind::Text));
    }
    let name = row.columns()[column].type_info().name();
    match name {
        "BOOLEAN" => row.try_get::<bool, _>(column).map(DatabaseValue::Boolean),
        "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" => {
            row.try_get::<i64, _>(column).map(DatabaseValue::Integer)
        }
        "DECIMAL" | "NEWDECIMAL" => row.try_get::<Decimal, _>(column).and_then(|value| {
            if value.scale() != 0 {
                return Err(SqlxError::ColumnDecode {
                    index: column.to_string(),
                    source: "non-integral metadata decimal".into(),
                });
            }
            i64::try_from(value.mantissa())
                .map(DatabaseValue::Integer)
                .map_err(|error| SqlxError::ColumnDecode {
                    index: column.to_string(),
                    source: Box::new(error),
                })
        }),
        "FLOAT" => row
            .try_get::<f32, _>(column)
            .map(|value| DatabaseValue::Real(f64::from(value))),
        "DOUBLE" => row.try_get::<f64, _>(column).map(DatabaseValue::Real),
        "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" => row
            .try_get::<Vec<u8>, _>(column)
            .map(|value| DatabaseValue::Bytes(Zeroizing::new(value))),
        // MariaDB marks VARCHAR values using a *_bin collation with the
        // protocol BINARY flag, so SQLx reports them as VARBINARY/BINARY. The
        // reviewed metadata schema has no physical VARBINARY columns; actual
        // binary fields are BLOBs. Decode these identity columns as strict
        // UTF-8 text and reject any non-text payload.
        "BINARY" | "VARBINARY" => row
            .try_get::<Vec<u8>, _>(column)
            .and_then(|value| {
                String::from_utf8(value).map_err(|error| SqlxError::ColumnDecode {
                    index: column.to_string(),
                    source: Box::new(error),
                })
            })
            .map(|value| DatabaseValue::Text(Zeroizing::new(value))),
        "VARCHAR" | "VAR_STRING" | "STRING" | "TEXT" | "TINYTEXT" | "MEDIUMTEXT" | "LONGTEXT" => {
            row.try_get::<String, _>(column)
                .map(|value| DatabaseValue::Text(Zeroizing::new(value)))
        }
        _ => return Err(ExternalDatabaseError::Corrupt),
    }
    .map_err(|_| ExternalDatabaseError::Corrupt)
}

fn classify(error: &SqlxError) -> ExternalDatabaseError {
    // MySQL's DatabaseError::code() is SQLSTATE, not its vendor number.
    // MariaDB uses generic HY000/70100 states for several actionable errors;
    // inspect the typed number without ever exposing the server message.
    if let SqlxError::Database(database) = error
        && let Some(mariadb) = database.try_downcast_ref::<sqlx_mysql::MySqlDatabaseError>()
    {
        match mariadb.number() {
            1045 => return ExternalDatabaseError::Authentication,
            1205 | 1969 | 3024 => return ExternalDatabaseError::Timeout,
            1213 => return ExternalDatabaseError::Deadlock,
            1048 | 1062 | 1364 | 1451 | 1452 | 3819 | 4025 => {
                return ExternalDatabaseError::Conflict;
            }
            1264 | 1366 | 1406 => return ExternalDatabaseError::Corrupt,
            _ => {}
        }
    }
    match error {
        SqlxError::Io(_) | SqlxError::Tls(_) | SqlxError::PoolTimedOut => {
            ExternalDatabaseError::Unavailable
        }
        SqlxError::PoolClosed | SqlxError::WorkerCrashed => ExternalDatabaseError::Closed,
        SqlxError::Configuration(_) => ExternalDatabaseError::Configuration,
        SqlxError::Protocol(_) => ExternalDatabaseError::Protocol,
        SqlxError::Database(error) => match error.code().as_deref() {
            Some("28P01" | "28000") => ExternalDatabaseError::Authentication,
            Some("40001") => ExternalDatabaseError::Serialization,
            Some("40P01") => ExternalDatabaseError::Deadlock,
            Some("57014") => ExternalDatabaseError::Timeout,
            Some("23000" | "23502" | "23503" | "23505" | "23514") => {
                ExternalDatabaseError::Conflict
            }
            // Values have already passed the application's bounded model.
            // A driver-side data exception therefore means the reviewed
            // physical schema/encoding contract drifted, not that the server
            // became unavailable. MariaDB vendor numbers are handled above.
            Some(code) if code.starts_with("22") => ExternalDatabaseError::Corrupt,
            Some(code) if code.starts_with("42") => ExternalDatabaseError::Corrupt,
            _ => ExternalDatabaseError::Unavailable,
        },
        SqlxError::ColumnDecode { .. }
        | SqlxError::ColumnNotFound(_)
        | SqlxError::ColumnIndexOutOfBounds { .. }
        | SqlxError::Decode(_)
        | SqlxError::TypeNotFound { .. } => ExternalDatabaseError::Corrupt,
        _ => ExternalDatabaseError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_connection_debug_never_disclose_contents() {
        let text = DatabaseValue::from("private-秘密".to_owned());
        let bytes = DatabaseValue::from(b"private-binary".to_vec());
        assert!(!format!("{text:?}").contains("private"));
        assert!(!format!("{text:?}").contains("秘密"));
        assert!(!format!("{bytes:?}").contains("private"));
    }

    #[test]
    fn transport_refuses_sqlite_and_parameter_contract_drift_without_io() {
        assert!(matches!(
            ExternalDatabaseConnection::connect(&Database::Sqlite {}),
            Err(ExternalDatabaseError::Configuration)
        ));
        let statement =
            super::super::compile_statement(DatabaseBackend::Postgresql, "SELECT ?1,?2", 2)
                .unwrap();
        assert_eq!(statement.logical_parameter_count(), 2);
        assert_eq!(statement.physical_order(), &[1, 2]);
    }
}
