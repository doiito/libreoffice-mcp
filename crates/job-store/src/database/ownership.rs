//! Database-visible single-service ownership shared by the connections of one
//! locked Workspace. Separate services cannot reclaim each other's live jobs.

use super::{
    DatabaseBackend, DatabaseValue, ExternalDatabaseConnection, ExternalDatabaseError,
    ExternalTransaction, compile_statement,
};
use lomcp_config::Database;
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Eq, Hash, PartialEq)]
struct OwnerKey {
    workspace_instance: String,
    backend: &'static str,
    host: String,
    port: u16,
    database: String,
}

struct DatabaseOwner {
    keeper: ExternalDatabaseConnection,
    proof: String,
    connection_id: i64,
    limit: usize,
    active: AtomicUsize,
    lost: AtomicBool,
    shutdown: Arc<super::ShutdownDeadline>,
}

type Registry = Mutex<HashMap<OwnerKey, Weak<DatabaseOwner>>>;
static OWNERS: OnceLock<Registry> = OnceLock::new();

pub(crate) struct OwnerPermit(Arc<DatabaseOwner>);

impl Drop for OwnerPermit {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn scalar_integer(
    connection: &ExternalDatabaseConnection,
    sql: &str,
    parameters: Vec<DatabaseValue>,
) -> Result<i64, ExternalDatabaseError> {
    let statement = compile_statement(connection.backend(), sql, parameters.len())
        .map_err(|_| ExternalDatabaseError::Protocol)?;
    let result = connection.query(&statement, parameters, 1)?;
    match result.rows.as_slice() {
        [row] => match row.as_slice() {
            [DatabaseValue::Integer(value)] => Ok(*value),
            [DatabaseValue::Boolean(value)] => Ok(i64::from(*value)),
            _ => Err(ExternalDatabaseError::Protocol),
        },
        _ => Err(ExternalDatabaseError::Protocol),
    }
}

impl DatabaseOwner {
    fn connect(config: &Database, instance: &str) -> Result<Self, ExternalDatabaseError> {
        let external = config
            .external()
            .ok_or(ExternalDatabaseError::Configuration)?;
        if !(2..=32).contains(&external.max_connections) {
            return Err(ExternalDatabaseError::Configuration);
        }
        let shutdown = Arc::new(super::ShutdownDeadline::default());
        let keeper = ExternalDatabaseConnection::connect_owned(config, shutdown.clone())?;
        let lock = match keeper.backend() {
            DatabaseBackend::Postgresql => {
                "SELECT pg_catalog.pg_try_advisory_lock(pg_catalog.hashtextextended('lomcp-service:' || pg_catalog.current_database(),0))"
            }
            DatabaseBackend::Mariadb => {
                "SELECT GET_LOCK(CONCAT('lomcp-service:',LEFT(SHA2(DATABASE(),256),40)),0)"
            }
            DatabaseBackend::Sqlite => return Err(ExternalDatabaseError::Configuration),
        };
        if scalar_integer(&keeper, lock, Vec::new())? != 1 {
            return Err(ExternalDatabaseError::Conflict);
        }
        let proof = format!("lomcp-owner:{instance}");
        let proof_lock = match keeper.backend() {
            DatabaseBackend::Postgresql => {
                "SELECT pg_catalog.pg_try_advisory_lock(pg_catalog.hashtextextended(?1,0))"
            }
            DatabaseBackend::Mariadb => "SELECT GET_LOCK(?1,0)",
            DatabaseBackend::Sqlite => unreachable!(),
        };
        if scalar_integer(&keeper, proof_lock, vec![proof.clone().into()])? != 1 {
            return Err(ExternalDatabaseError::Conflict);
        }
        let identity = match keeper.backend() {
            DatabaseBackend::Postgresql => "SELECT pg_catalog.pg_backend_pid()",
            DatabaseBackend::Mariadb => "SELECT CAST(CONNECTION_ID() AS SIGNED)",
            DatabaseBackend::Sqlite => unreachable!(),
        };
        let connection_id = scalar_integer(&keeper, identity, Vec::new())?;
        Ok(Self {
            keeper,
            proof,
            connection_id,
            // One configured connection is reserved for the ownership session.
            limit: usize::from(external.max_connections) - 1,
            active: AtomicUsize::new(0),
            lost: AtomicBool::new(false),
            shutdown,
        })
    }

    fn permit(self: &Arc<Self>) -> Result<OwnerPermit, ExternalDatabaseError> {
        self.check_alive()?;
        self.active
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < self.limit).then_some(active + 1)
            })
            .map_err(|_| ExternalDatabaseError::Conflict)?;
        Ok(OwnerPermit(self.clone()))
    }

    fn check_alive(&self) -> Result<(), ExternalDatabaseError> {
        if self.lost.load(Ordering::Acquire) {
            return Err(ExternalDatabaseError::Closed);
        }
        if let Err(error) = self.keeper.health() {
            self.lost.store(true, Ordering::Release);
            return Err(error);
        }
        Ok(())
    }
}

impl OwnerPermit {
    pub(crate) fn shutdown_deadline(&self) -> Arc<super::ShutdownDeadline> {
        self.0.shutdown.clone()
    }
    pub(super) fn check_alive(&self) -> Result<(), ExternalDatabaseError> {
        self.0.check_alive()
    }

    /// Called only after the business transaction holds store_config's writer
    /// row. A successor service must acquire that same row before recovery, so
    /// an already validated old transaction can finish before ownership handoff;
    /// later old transactions cannot cross the lost ownership proof.
    pub(super) fn validate(
        &self,
        transaction: &ExternalTransaction<'_>,
    ) -> Result<(), ExternalDatabaseError> {
        self.check_alive()?;
        let sql = match transaction.backend() {
            DatabaseBackend::Postgresql => {
                "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_locks WHERE locktype='advisory' AND pid=?1 AND granted AND database=(SELECT oid FROM pg_catalog.pg_database WHERE datname=pg_catalog.current_database()) AND classid=((pg_catalog.hashtextextended(?2,0)>>32)&4294967295)::oid AND objid=(pg_catalog.hashtextextended(?2,0)&4294967295)::oid AND objsubid=1)"
            }
            DatabaseBackend::Mariadb => "SELECT CAST(IS_USED_LOCK(?2)=?1 AS SIGNED)",
            DatabaseBackend::Sqlite => return Err(ExternalDatabaseError::Configuration),
        };
        let statement = compile_statement(transaction.backend(), sql, 2)
            .map_err(|_| ExternalDatabaseError::Protocol)?;
        let result = transaction.query(
            &statement,
            vec![self.0.connection_id.into(), self.0.proof.clone().into()],
            1,
        )?;
        let owned = matches!(result.rows.as_slice(), [row] if matches!(row.as_slice(),
            [DatabaseValue::Boolean(true)] | [DatabaseValue::Integer(1)]));
        if !owned {
            self.0.lost.store(true, Ordering::Release);
            return Err(ExternalDatabaseError::Closed);
        }
        Ok(())
    }
}

pub(crate) fn acquire(
    config: &Database,
    instance: &str,
) -> Result<OwnerPermit, ExternalDatabaseError> {
    let external = config
        .external()
        .ok_or(ExternalDatabaseError::Configuration)?;
    let key = OwnerKey {
        workspace_instance: instance.to_owned(),
        backend: config.backend(),
        host: external.host.clone(),
        port: external.port,
        database: external.database.clone(),
    };
    let mut registry = super::deadline::lock(OWNERS.get_or_init(|| Mutex::new(HashMap::new())))?;
    registry.retain(|_, owner| owner.strong_count() != 0);
    if let Some(owner) = registry.get(&key).and_then(Weak::upgrade) {
        if owner.limit + 1 != usize::from(external.max_connections) {
            return Err(ExternalDatabaseError::Configuration);
        }
        return owner.permit();
    }
    let owner = Arc::new(DatabaseOwner::connect(config, instance)?);
    let permit = owner.permit()?;
    registry.insert(key, Arc::downgrade(&owner));
    Ok(permit)
}
