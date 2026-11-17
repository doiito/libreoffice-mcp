use crate::database::{
    DatabaseRow, DatabaseSession, DbError, MetadataConnection as Connection,
    MetadataTransaction as Transaction, MetadataTransactionBehavior as TransactionBehavior,
    OptionalExtension, acquire_database_owner, initialize_external_schema, params,
    validate_external_schema,
};
use crate::*;
use lomcp_config::Database as DatabaseConfig;
use lomcp_workspace::activity::{IoPhase, PhaseScope};
use lomcp_workspace::{Digest, InboxName, IoBudget, PublishedArtifact, TenantId, Workspace};
use rusqlite::OpenFlags;
use sha2::{Digest as _, Sha256};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub(super) const APPLICATION_ID: i64 = 0x4c4f4d43; // LOMC
const SCHEMA_VERSION: i64 = 10;
pub(super) const COMPILED_METADATA_SCHEMA_VERSION: i64 = SCHEMA_VERSION;
mod documents;
mod private_audit;
pub use private_audit::PrivateSuggestionAudit;
mod private_fill;
mod private_preview;
mod storage;
mod suggestions;

struct ConnectionGuard<'a> {
    connection: MutexGuard<'a, Connection>,
    _activity: PhaseScope,
}
impl Deref for ConnectionGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.connection
    }
}
impl DerefMut for ConnectionGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
}

impl DatabaseSession for ConnectionGuard<'_> {
    fn execute<P: crate::database::DatabaseParams>(
        &self,
        sql: &str,
        parameters: P,
    ) -> Result<usize, DbError> {
        self.connection.execute(sql, parameters)
    }
    fn query_row<P, T, F>(&self, sql: &str, parameters: P, map: F) -> Result<T, DbError>
    where
        P: crate::database::DatabaseParams,
        F: FnOnce(&DatabaseRow<'_>) -> Result<T, DbError>,
    {
        self.connection.query_row(sql, parameters, map)
    }
    fn prepare<'session>(
        &'session self,
        sql: &str,
    ) -> Result<crate::database::MetadataStatement<'session>, DbError> {
        self.connection.prepare(sql)
    }
}

fn commit_transaction(tx: Transaction<'_>) -> Result<(), DbError> {
    let _activity = PhaseScope::enter(IoPhase::MetadataCommit);
    tx.commit()
}

fn commit_sqlite_transaction(tx: rusqlite::Transaction<'_>) -> Result<(), rusqlite::Error> {
    let _activity = PhaseScope::enter(IoPhase::MetadataCommit);
    tx.commit()
}

pub struct JobStore {
    connection: Mutex<Connection>,
    workspace: Arc<Workspace>,
    policy: StorePolicy,
    clock: Arc<dyn Clock>,
    generator: Mutex<ulid::Generator>,
    owner: String,
    recovery_cursor: Mutex<Option<(i64, String, String, String)>>,
    metadata_shutdown: Option<Arc<crate::database::ShutdownDeadline>>,
}

impl JobStore {
    /// Each instance owns a connection. Multiple connections may share the same
    /// locked Workspace, and transactions enforce the same persisted policy.
    pub fn open(
        workspace: Arc<Workspace>,
        policy: StorePolicy,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Error> {
        Self::open_with_budget(
            workspace,
            policy,
            clock,
            &IoBudget::new(Duration::from_secs(60)),
        )
    }
    pub fn open_with_budget(
        workspace: Arc<Workspace>,
        policy: StorePolicy,
        clock: Arc<dyn Clock>,
        budget: &IoBudget,
    ) -> Result<Self, Error> {
        workspace.check_io(budget)?;
        policy.validate()?;
        let _initialization = {
            let _activity = PhaseScope::enter(IoPhase::MetadataLock);
            workspace.lock_metadata_initialization_with_budget(budget)?
        };
        let mut connection = rusqlite::Connection::open_with_flags(
            workspace.database_path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE
                | OpenFlags::SQLITE_OPEN_FULL_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        let app_id: i64 = connection.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if !matches!(
            (app_id, version),
            (0, 0) | (APPLICATION_ID, 1..=SCHEMA_VERSION)
        ) {
            return Err(Error::Corrupt);
        }
        initialize_wal(&connection, budget)?;
        connection.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=OFF; PRAGMA trusted_schema=OFF;
            PRAGMA secure_delete=ON; PRAGMA wal_autocheckpoint=1000; PRAGMA journal_size_limit=67108864;
            PRAGMA max_page_count=131072;")?;
        connection.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        connection.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
        connection.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
        connection.set_limit(
            rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
            (MAX_JSON_BYTES * 4) as i32,
        )?;
        connection.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_SQL_LENGTH, 64 * 1024)?;
        connection.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Re-read under the migration lock; another connection may have opened
        // the workspace after our initial schema inspection.
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version == 0 {
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            if count != 0 {
                return Err(Error::Corrupt);
            }
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.execute_batch(include_str!("../sql/adapters/sqlite/private_audit_v7.sql"))?;
            tx.execute_batch(include_str!(
                "../sql/adapters/sqlite/private_receipt_v8.sql"
            ))?;
            tx.execute_batch(include_str!("../sql/adapters/sqlite/private_fill_v9.sql"))?;
            tx.execute_batch(include_str!(
                "../sql/adapters/sqlite/private_preview_v10.sql"
            ))?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.execute(
                "INSERT INTO store_config(singleton,policy) VALUES(1,?1)",
                [serde_json::to_string(&policy).map_err(|_| Error::Corrupt)?],
            )?;
        } else if !matches!(version, 1..=SCHEMA_VERSION) {
            return Err(Error::Corrupt);
        }
        let persisted: String = tx.query_row(
            "SELECT policy FROM store_config WHERE singleton=1",
            [],
            |r| r.get(0),
        )?;
        if persisted != serde_json::to_string(&policy).map_err(|_| Error::Corrupt)? {
            return Err(Error::PolicyMismatch);
        }
        if version == 1 {
            crate::migration::from_v1(&tx)?;
        }
        if matches!(version, 1 | 2) {
            crate::migration::from_v2(&tx)?;
        }
        if matches!(version, 1..=3) {
            crate::migration::from_v3(&tx)?;
        }
        if matches!(version, 1..=4) {
            crate::migration::from_v4(&tx)?;
        }
        if matches!(version, 1..=5) {
            crate::migration::from_v5(&tx)?;
        }
        if matches!(version, 1..=6) {
            crate::migration::from_v6(&tx)?;
        }
        if matches!(version, 1..=7) {
            crate::migration::from_v7(&tx)?;
        }
        if matches!(version, 1..=8) {
            crate::migration::from_v8(&tx)?;
        }
        if matches!(version, 1..=9) {
            crate::migration::from_v9(&tx)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        if version == 10 {
            crate::migration::validate_v10(&tx)?;
        }
        suggestions::validate(&tx)?;
        DatabaseSession::execute(
            &tx,
            include_str!("../sql/portable/audit_recover.sql"),
            params![clock.now_ms(), workspace.instance_id()],
        )?;
        if tx
            .prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_some()
        {
            return Err(Error::Corrupt);
        }
        commit_sqlite_transaction(tx)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        if !connection.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))? {
            return Err(Error::Corrupt);
        }
        let connection = Connection::Sqlite(connection);
        let owner = workspace.instance_id();
        let store = Self {
            connection: Mutex::new(connection),
            workspace: workspace.clone(),
            policy,
            clock,
            generator: Mutex::new(ulid::Generator::new()),
            owner,
            recovery_cursor: Mutex::new(None),
            metadata_shutdown: None,
        };
        // The OS root lock proves all older owners are gone. Connections in
        // this process share an owner, so opening another cannot reclaim them.
        store.initialize_storage(budget)?;
        store.workspace.check_io(budget)?;
        store.recover(true)?;
        store.recover_publications_with_budget(budget)?;
        store.workspace.check_io(budget)?;
        Ok(store)
    }

    pub fn open_with_database(
        workspace: Arc<Workspace>,
        policy: StorePolicy,
        clock: Arc<dyn Clock>,
        database: &DatabaseConfig,
    ) -> Result<Self, Error> {
        Self::open_with_database_and_budget(
            workspace,
            policy,
            clock,
            database,
            &IoBudget::new(Duration::from_secs(60)),
        )
    }

    pub fn open_with_database_and_budget(
        workspace: Arc<Workspace>,
        policy: StorePolicy,
        clock: Arc<dyn Clock>,
        database: &DatabaseConfig,
        budget: &IoBudget,
    ) -> Result<Self, Error> {
        if matches!(database, DatabaseConfig::Sqlite {}) {
            return Self::open_with_budget(workspace, policy, clock, budget);
        }
        let _deadline = crate::database::MetadataDeadline::enter(budget);
        workspace.check_io(budget)?;
        policy.validate()?;
        let _initialization = {
            let _activity = PhaseScope::enter(IoPhase::MetadataLock);
            workspace.lock_metadata_initialization_with_budget(budget)?
        };
        budget.check()?;
        let ownership = acquire_database_owner(database, &workspace.instance_id())
            .map_err(DbError::from)
            .map_err(|source| Error::DatabaseStartup {
                stage: "deployment ownership",
                source,
            })?;
        budget.check()?;
        let shutdown = ownership.shutdown_deadline();
        let external = ExternalDatabaseConnection::connect_owned(database, shutdown.clone())
            .map_err(DbError::from)
            .map_err(|source| Error::DatabaseStartup {
                stage: "connect",
                source,
            })?;
        let mut connection = Connection::from_external(external);
        let persisted_policy = serde_json::to_string(&policy).map_err(|_| Error::Corrupt)?;
        let authority = external_authority_sha256(&workspace)?;
        match initialize_external_schema(
            &mut connection,
            &authority,
            &persisted_policy,
            clock.now_ms(),
        ) {
            Ok(()) => {}
            Err(DbError::Conflict) => return Err(Error::PolicyMismatch),
            Err(error) => {
                return Err(Error::DatabaseStartup {
                    stage: "schema",
                    source: error,
                });
            }
        }
        connection.attach_owner(ownership)?;
        suggestions::validate(&connection)
            .map_err(|error| Error::database_startup("suggestion validation", error))?;
        DatabaseSession::execute(
            &connection,
            include_str!("../sql/portable/audit_recover.sql"),
            params![clock.now_ms(), workspace.instance_id()],
        )
        .map_err(|source| Error::DatabaseStartup {
            stage: "private audit recovery",
            source,
        })?;
        budget.check()?;
        let owner = workspace.instance_id();
        let store = Self {
            connection: Mutex::new(connection),
            workspace: workspace.clone(),
            policy,
            clock,
            generator: Mutex::new(ulid::Generator::new()),
            owner,
            recovery_cursor: Mutex::new(None),
            metadata_shutdown: Some(shutdown),
        };
        store
            .initialize_storage(budget)
            .map_err(|error| Error::database_startup("storage identity", error))?;
        store.workspace.check_io(budget)?;
        store
            .recover(true)
            .map_err(|error| Error::database_startup("job recovery", error))?;
        store
            .recover_publications_with_budget(budget)
            .map_err(|error| Error::database_startup("publication recovery", error))?;
        store.workspace.check_io(budget)?;
        Ok(store)
    }

    pub fn policy(&self) -> &StorePolicy {
        &self.policy
    }

    /// Shorten the common external metadata deadline without taking a database
    /// or connection lock. SQLite keeps its existing drain diagnostics.
    pub fn begin_shutdown_deadline(&self, deadline: std::time::Instant) {
        if let Some(shutdown) = &self.metadata_shutdown {
            shutdown.shorten(deadline);
        }
    }

    /// For startup/readiness checks, not for every polling request.
    pub fn health(&self) -> Result<StoreHealth, Error> {
        let connection = self.connection()?;
        match connection.backend() {
            DatabaseBackend::Sqlite => {
                let connection = connection.sqlite()?;
                Ok(StoreHealth {
                    backend: "sqlite",
                    schema_version: connection
                        .pragma_query_value(None, "user_version", |r| r.get(0))?,
                    wal: connection
                        .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))?
                        == "wal",
                    full_sync: connection
                        .pragma_query_value(None, "synchronous", |r| r.get::<_, i64>(0))?
                        == 2,
                    foreign_keys: connection
                        .pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))?,
                    trusted_schema_disabled: !connection.pragma_query_value(
                        None,
                        "trusted_schema",
                        |r| r.get::<_, bool>(0),
                    )?,
                    quick_check_ok: connection
                        .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?
                        == "ok",
                })
            }
            backend => {
                connection.external_health()?;
                let policy = serde_json::to_string(&self.policy).map_err(|_| Error::Corrupt)?;
                let authority = external_authority_sha256(&self.workspace)?;
                validate_external_schema(&connection, &authority, &policy)?;
                Ok(StoreHealth {
                    backend: match backend {
                        DatabaseBackend::Postgresql => "postgresql",
                        DatabaseBackend::Mariadb => "mariadb",
                        DatabaseBackend::Sqlite => unreachable!(),
                    },
                    schema_version: SCHEMA_VERSION,
                    wal: false,
                    full_sync: false,
                    foreign_keys: true,
                    trusted_schema_disabled: true,
                    quick_check_ok: true,
                })
            }
        }
    }

    pub fn enqueue(&self, request: Submission) -> Result<Enqueued, Error> {
        self.enqueue_inner(request, None, None, None)
    }
    fn enqueue_inner(
        &self,
        mut request: Submission,
        admission: Option<NativeAdmission>,
        suggested_fill: Option<(SuggestionFillRequest, PrivateAuditPolicy)>,
        suggestion_preview: Option<(PrivateSuggestionRequest, PrivateAuditPolicy)>,
    ) -> Result<Enqueued, Error> {
        if !(1..=1_800_000).contains(&request.timeout_ms)
            || request.reserve_bytes > self.policy.max_tenant_storage_bytes
        {
            return Err(Error::Invalid("job budget"));
        }
        if let Some(key) = &request.idempotency_key
            && (key.is_empty() || key.len() > 128 || !key.bytes().all(|c| c.is_ascii_graphic()))
        {
            return Err(Error::Invalid("idempotency key"));
        }
        if suggested_fill.is_some()
            && (request.operation != Operation::Fill
                || admission.as_ref().is_none_or(|value| {
                    value.target.is_some() || matches!(&value.source, InputRef::Empty)
                }))
        {
            return Err(Error::Invalid("suggestion fill admission"));
        }
        if suggestion_preview.is_some()
            && (suggested_fill.is_some()
                || request.operation != Operation::Fill
                || admission.as_ref().is_none_or(|value| {
                    value.target.is_some() || matches!(&value.source, InputRef::Empty)
                }))
        {
            return Err(Error::Invalid("suggestion preview admission"));
        }
        let private_digest = suggested_fill
            .as_ref()
            .map(|(authorization, _)| authorization.request_digest())
            .or_else(|| {
                suggestion_preview
                    .as_ref()
                    .map(|(request, _)| request.request_digest())
            });
        let intent_hash = bound_request_hash(request_hash(&request), private_digest);
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let dedupe_until = time_after(now, self.policy.dedupe_ttl_ms)?;
        if let Some(key) = &request.idempotency_key {
            let binding: Option<(String, String)> = tx.query_row(
                "SELECT request_hash,job_id FROM dedupe WHERE tenant=?1 AND \"key\"=?2 AND expires_at>?3",
                params![request.tenant.as_str(), key, now], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            if let Some((old_hash, id)) = binding {
                if old_hash != intent_hash {
                    return Err(Error::IdempotencyConflict);
                }
                if admission.is_some() {
                    documents::check_intent(&tx, &id, &intent_hash)?;
                }
                if let Some((authorization, _)) = &suggested_fill {
                    private_fill::check_existing(&tx, &request.tenant, &id, authorization, now)?;
                }
                if let Some((private, _)) = &suggestion_preview {
                    private_preview::check_existing(&tx, &request.tenant, &id, private, now)?;
                }
                return Ok(Enqueued {
                    id: JobId::parse(id)?,
                    reused: true,
                });
            }
            tx.execute(
                "DELETE FROM dedupe WHERE tenant=?1 AND \"key\"=?2",
                params![request.tenant.as_str(), key],
            )?;
        }
        let source = admission
            .as_ref()
            .map(|admission| documents::resolve_input(&tx, &request.tenant, &admission.source, now))
            .transpose()?;
        if let Some((digest, _)) = &source {
            request.input_digest = digest.clone();
        }
        if let Some(admission) = &admission {
            if let Some(target) = &admission.target {
                if request.operation != Operation::Document {
                    return Err(Error::Invalid("document write operation"));
                }
                documents::check_target(&tx, &request.tenant, target)?;
            }
            if matches!(admission.source, InputRef::Empty)
                && !matches!(admission.target, Some(WriteTarget::New(_)))
            {
                return Err(Error::Invalid("empty source"));
            }
        }
        let hash = bound_request_hash(request_hash(&request), private_digest);
        let (global, tenant): (i64, i64) = tx.query_row(
            include_str!("../sql/portable/active_jobs.sql"),
            [request.tenant.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if global >= i64::from(self.policy.max_active_jobs)
            || tenant >= i64::from(self.policy.max_tenant_active_jobs)
        {
            return Err(Error::Capacity);
        }
        storage_capacity(&tx, &self.policy, &request.tenant, request.reserve_bytes)?;
        let id = self.next_id()?;
        tx.execute("INSERT INTO jobs(id,tenant,operation,input_digest,engine_revision,request_hash,context,body,state,
            created_at,updated_at,available_at,timeout_ms,reserved_bytes,stage)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'queued',?9,?9,?9,?10,?11,'queued')",
            params![id.as_str(), request.tenant.as_str(), request.operation.as_str(), request.input_digest.as_str(), request.engine_revision.as_str(),
                hash, request.context.as_str(), request.body.as_str(), now, request.timeout_ms, to_i64(request.reserve_bytes)?])?;
        if let Some(key) = request.idempotency_key {
            tx.execute("INSERT INTO dedupe(tenant,\"key\",request_hash,job_id,expires_at) VALUES(?1,?2,?3,?4,?5)",
                params![request.tenant.as_str(), key, intent_hash, id.as_str(), dedupe_until])?;
        }
        if let Some(admission) = admission {
            documents::record_admission(
                &tx,
                &request.tenant,
                &id,
                &intent_hash,
                &admission,
                source.and_then(|(_, s)| s),
            )?;
        }
        if let Some((authorization, policy)) = &suggested_fill {
            private_fill::record(
                self,
                &tx,
                private_fill::RecordContext::new(
                    &request.tenant,
                    &id,
                    &request.input_digest,
                    *policy,
                    now,
                ),
                authorization,
            )?;
        }
        if let Some((private, policy)) = &suggestion_preview {
            private_preview::record(
                self,
                &tx,
                private_preview::RecordContext {
                    tenant: &request.tenant,
                    job: &id,
                    input: &request.input_digest,
                    policy: *policy,
                    now,
                },
                private,
            )?;
        }
        audit(
            &tx,
            &request.tenant,
            &id,
            "submitted",
            Some(request.body.as_str()),
            now,
        )?;
        commit_transaction(tx)?;
        Ok(Enqueued { id, reused: false })
    }

    /// Claims a queued request exactly once across all connections. A worker
    /// must heartbeat before the lease expires; expiration never grants grace.
    pub fn claim(&self) -> Result<Option<Lease>, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let lease_until = time_after(now, self.policy.lease_ms)?;
        let row = tx.query_row("SELECT id,tenant,operation,input_digest,engine_revision,body,context,timeout_ms,reserved_bytes,attempt
            FROM jobs WHERE state='queued' AND available_at<=?1 ORDER BY available_at,created_at,id LIMIT 1", [now], |r| {
            Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,
                r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,i64>(7)?,r.get::<_,i64>(8)?,r.get::<_,u32>(9)?))
        }).optional()?;
        let Some((
            id,
            tenant,
            operation,
            input,
            engine,
            body,
            context,
            timeout_ms,
            reserve_bytes,
            previous_attempt,
        )) = row
        else {
            return Ok(None);
        };
        if previous_attempt >= self.policy.max_attempts {
            return Err(Error::Corrupt);
        }
        let attempt = previous_attempt + 1;
        let token = self.next_id()?.as_str().to_owned();
        let id = JobId::parse(id)?;
        let tenant = TenantId::parse(tenant)?;
        let lease = Lease {
            tenant,
            id,
            token,
            attempt,
            operation: operation_parse(&operation)?,
            input_digest: Digest::parse(input)?,
            engine_revision: Digest::parse(engine)?,
            body: CanonicalJson::parse(&body)?,
            context: CanonicalJson::parse(&context)?,
            timeout_ms,
            reserve_bytes: to_u64(reserve_bytes)?,
        };
        tx.execute("UPDATE jobs SET state='running',attempt=?1,lease_token=?2,owner=?3,lease_until=?4,updated_at=?5,stage='loading',error_code=NULL WHERE id=?6 AND state='queued'",
            params![attempt,lease.token,self.owner,lease_until,now,lease.id.as_str()])?;
        tx.execute(
            "INSERT INTO attempts(job_id,attempt,token,owner,started_at) VALUES(?1,?2,?3,?4,?5)",
            params![lease.id.as_str(), attempt, lease.token, self.owner, now],
        )?;
        audit(&tx, &lease.tenant, &lease.id, "started", None, now)?;
        match storage_capacity(&tx, &self.policy, &lease.tenant, 0) {
            Ok(()) => (),
            Err(Error::Capacity) => {
                finish_failure(
                    &tx,
                    AttemptRef {
                        tenant: &lease.tenant,
                        id: &lease.id,
                        attempt: lease.attempt,
                    },
                    FailureCode::StorageCapacity.as_str(),
                    false,
                    now,
                    &self.policy,
                )?;
                commit_transaction(tx)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        commit_transaction(tx)?;
        Ok(Some(lease))
    }

    pub fn heartbeat(&self, lease: &Lease, stage: Stage) -> Result<(), Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let until = time_after(now, self.policy.lease_ms)?;
        let changed = tx.execute("UPDATE jobs SET lease_until=?1,updated_at=?2,stage=?3
            WHERE tenant=?4 AND id=?5 AND lease_token=?6 AND owner=?7 AND state='running' AND lease_until>?2",
            params![until,now,stage.as_str(),lease.tenant.as_str(),lease.id.as_str(),lease.token,self.owner])?;
        if changed != 1 {
            return Err(Error::StaleLease);
        }
        tx.execute(
            include_str!("../sql/portable/audit_claim_renew.sql"),
            params![
                until,
                lease.tenant.as_str(),
                lease.id.as_str(),
                lease.attempt,
                lease.token,
                self.owner,
                now
            ],
        )?;
        commit_transaction(tx)?;
        Ok(())
    }

    /// The caller publishes first, then passes its unforgeable workspace
    /// receipt here. On transaction failure use abort_publication, which first
    /// checks whether the commit was actually registered before deleting bytes.
    pub fn succeed(
        &self,
        lease: &Lease,
        result: &CanonicalJson,
        artifact: Option<&PublishedArtifact>,
    ) -> Result<(), Error> {
        self.succeed_with_media(
            lease,
            result,
            artifact,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        )
    }

    pub fn succeed_with_media(
        &self,
        lease: &Lease,
        result: &CanonicalJson,
        artifact: Option<&PublishedArtifact>,
        media_type: &str,
    ) -> Result<(), Error> {
        self.finish_success(lease, result, artifact, media_type, false, None)
    }
    fn finish_success(
        &self,
        lease: &Lease,
        result: &CanonicalJson,
        artifact: Option<&PublishedArtifact>,
        media_type: &str,
        allow_write: bool,
        authorization: Option<&ValidatedFillAuthorization>,
    ) -> Result<(), Error> {
        if !matches!(
            media_type,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                | "application/x-ndjson"
        ) || media_type == "application/x-ndjson" && lease.operation != Operation::Document
        {
            return Err(Error::Invalid("artifact media type"));
        }
        if let Some(artifact) = artifact
            && (!self.workspace.owns_publication(&lease.tenant, artifact)
                || artifact.size() > lease.reserve_bytes)
        {
            return Err(Error::Invalid("artifact publication or reservation"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let result_until = time_after(now, self.policy.result_ttl_ms)?;
        let artifact_until = time_after(now, self.policy.artifact_ttl_ms)?;
        fence(&tx, lease, &self.owner, now)?;
        let authorization_required = private_fill::required(&tx, &lease.tenant, &lease.id)?;
        if authorization_required != authorization.is_some() {
            return Err(Error::SuggestionConflict);
        }
        suggestions::guard_success(&tx, lease, artifact.is_some())?;
        if let Some(artifact) = artifact {
            storage::complete_publication(
                &tx,
                lease,
                artifact,
                self.workspace.is_remote() || allow_write,
            )?;
            tx.execute("INSERT INTO artifacts(id,tenant,job_id,digest,size,created_at,expires_at,media_type) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![artifact.id().as_str(),lease.tenant.as_str(),lease.id.as_str(),artifact.digest().as_str(),to_i64(artifact.size())?,now,artifact_until,media_type])?;
        }
        let saved = documents::commit_document(&tx, lease, artifact, allow_write, now)?;
        let mut completed = result.clone();
        if let Some(saved) = saved {
            let mut value: serde_json::Value =
                serde_json::from_str(result.as_str()).map_err(|_| Error::Corrupt)?;
            let document = value
                .get_mut("document")
                .and_then(serde_json::Value::as_object_mut)
                .ok_or(Error::Invalid("document result"))?;
            document.insert("saved".into(), true.into());
            document.insert(
                "file".into(),
                serde_json::to_value(saved).map_err(|_| Error::Corrupt)?,
            );
            completed = CanonicalJson::parse(&value.to_string())?;
        }
        if let Some(authorization) = authorization {
            private_fill::consume(&tx, lease, authorization, now)?;
        }
        tx.execute(
            "DELETE FROM job_inputs WHERE job_id=?1",
            [lease.id.as_str()],
        )?;
        tx.execute("UPDATE jobs SET state='succeeded',result=?1,finished_at=?2,result_expires_at=?3,updated_at=?2,
            reserved_bytes=0,lease_token=NULL,owner=NULL,lease_until=NULL,stage='completed',error_code=NULL WHERE id=?4",
            params![completed.as_str(),now,result_until,lease.id.as_str()])?;
        end_attempt(&tx, lease.id.as_str(), lease.attempt, "succeeded", now)?;
        audit(
            &tx,
            &lease.tenant,
            &lease.id,
            "succeeded",
            Some(completed.as_str()),
            now,
        )?;
        commit_transaction(tx)?;
        Ok(())
    }

    /// Returns queued when an explicitly transient failure has one retry left.
    pub fn fail(&self, lease: &Lease, code: FailureCode) -> Result<JobState, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        let retry = code.retryable() && lease.attempt < self.policy.max_attempts;
        let state = finish_failure(
            &tx,
            AttemptRef {
                tenant: &lease.tenant,
                id: &lease.id,
                attempt: lease.attempt,
            },
            code.as_str(),
            retry,
            now,
            &self.policy,
        )?;
        commit_transaction(tx)?;
        Ok(state)
    }

    /// Cancelling a terminal job is idempotent and leaves its result intact.
    /// The transaction that commits first wins cancellation versus success.
    pub fn cancel(&self, tenant: &TenantId, id: &JobId) -> Result<JobState, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let expires = time_after(now, self.policy.result_ttl_ms)?;
        let row: Option<(String, u32, Option<i64>)> = tx
            .query_row(
                "SELECT state,attempt,result_expires_at FROM jobs WHERE tenant=?1 AND id=?2",
                params![tenant.as_str(), id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((state, attempt, until)) = row else {
            return Err(Error::NotFound);
        };
        let state = JobState::parse(&state)?;
        if !matches!(state, JobState::Queued | JobState::Running) {
            return Ok(if until.is_some_and(|v| v <= now) {
                JobState::Expired
            } else {
                state
            });
        }
        suggestions::close_calls(&tx, tenant, id, now)?;
        tx.execute("UPDATE jobs SET state='cancelled',stage='cancelled',error_code='CANCELLED',finished_at=?1,result_expires_at=?2,
            updated_at=?1,reserved_bytes=0,lease_token=NULL,owner=NULL,lease_until=NULL WHERE id=?3", params![now,expires,id.as_str()])?;
        if state == JobState::Running {
            end_attempt(&tx, id.as_str(), attempt, "cancelled", now)?;
        }
        audit(&tx, tenant, id, "cancelled", None, now)?;
        commit_transaction(tx)?;
        Ok(JobState::Cancelled)
    }

    pub fn get(&self, tenant: &TenantId, id: &JobId) -> Result<JobView, Error> {
        self.read_job(tenant, id, true)
    }

    /// Polling and queue listings must not read or parse a multi-MiB report.
    pub fn status(&self, tenant: &TenantId, id: &JobId) -> Result<JobView, Error> {
        self.read_job(tenant, id, false)
    }

    fn read_job(
        &self,
        tenant: &TenantId,
        id: &JobId,
        include_result: bool,
    ) -> Result<JobView, Error> {
        let connection = self.connection()?;
        let now = self.now()?;
        let row = connection.query_row("SELECT state,operation,created_at,updated_at,attempt,stage,error_code,CASE WHEN ?3=1 THEN result ELSE NULL END,result_expires_at FROM jobs WHERE tenant=?1 AND id=?2",
            params![tenant.as_str(),id.as_str(),include_result], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,
                r.get(6)?,r.get::<_,Option<String>>(7)?,r.get::<_,Option<i64>>(8)?))).optional()?.ok_or(Error::NotFound)?;
        let (state, op, created_at, updated_at, attempt, stage, error_code, result, until) = row;
        let expired = until.is_some_and(|v| v <= now);
        Ok(JobView {
            id: id.clone(),
            state: if expired {
                JobState::Expired
            } else {
                JobState::parse(&state)?
            },
            operation: operation_parse(&op)?,
            created_at,
            updated_at,
            attempt,
            stage: if expired { "expired".into() } else { stage },
            error_code,
            result: if expired {
                None
            } else {
                result.map(|v| CanonicalJson::parse(&v)).transpose()?
            },
            result_expires_at: until,
        })
    }

    /// A result is never downloadable through metadata belonging to another
    /// tenant or an uncommitted/stale attempt, even if its file is present.
    pub fn artifact(&self, tenant: &TenantId, id: &JobId) -> Result<ArtifactView, Error> {
        let connection = self.connection()?;
        let now = self.now()?;
        let pinned:Option<String>=connection.query_row("SELECT a.id FROM artifacts a WHERE a.tenant=?1 AND a.job_id=?2 AND EXISTS(SELECT 1 FROM documents d WHERE d.tenant=a.tenant AND d.artifact_id=a.id)",params![tenant.as_str(),id.as_str()],|r|r.get(0)).optional()?;
        if let Some(pinned) = pinned {
            return documents::public_artifact(
                &connection,
                tenant,
                &lomcp_workspace::ArtifactId::parse(pinned)?,
                now,
            );
        }
        let row: Option<(String, Option<i64>)> = connection
            .query_row(
                "SELECT state,result_expires_at FROM jobs WHERE tenant=?1 AND id=?2",
                params![tenant.as_str(), id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((state, until)) = row else {
            return Err(Error::NotFound);
        };
        if until.is_some_and(|v| v <= now) || state == "expired" {
            return Err(Error::Expired);
        }
        if state != "succeeded" {
            return Err(Error::NotFound);
        }
        let row: Option<(String,String,i64,String)> = connection.query_row("SELECT id,digest,size,media_type FROM artifacts
            WHERE tenant=?1 AND job_id=?2 AND expires_at>?3 AND NOT EXISTS(SELECT 1 FROM artifact_deletions d WHERE d.id=artifacts.id)",
            params![tenant.as_str(),id.as_str(),now], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let (id, digest, size, media_type) = row.ok_or(Error::NotFound)?;
        Ok(ArtifactView {
            id: lomcp_workspace::ArtifactId::parse(id)?,
            digest: Digest::parse(digest)?,
            size: to_u64(size)?,
            media_type,
        })
    }

    /// Recover expired leases during normal operation. Startup recovery of old
    /// owners is private and occurs only with the Workspace OS lock held.
    pub fn recover_expired_leases(&self) -> Result<usize, Error> {
        self.recover(false)
    }

    fn recover(&self, startup: bool) -> Result<usize, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let rows = {
            let mut statement = tx.prepare("SELECT tenant,id,attempt FROM jobs WHERE state='running' AND (lease_until<=?1 OR (?2=1 AND owner<>?3))")?;
            statement
                .query_map(params![now, startup, self.owner], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, u32>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (tenant, id, attempt) in &rows {
            finish_failure(
                &tx,
                AttemptRef {
                    tenant: &TenantId::parse(tenant)?,
                    id: &JobId::parse(id)?,
                    attempt: *attempt,
                },
                "WORKER_LOST",
                *attempt < self.policy.max_attempts,
                now,
                &self.policy,
            )?;
        }
        commit_transaction(tx)?;
        Ok(rows.len())
    }

    pub fn audit_page(
        &self,
        tenant: &TenantId,
        id: &JobId,
        after: i64,
        limit: u32,
    ) -> Result<Vec<AuditEvent>, Error> {
        page_limit(after, limit)?;
        let connection = self.connection()?;
        let now = self.now()?;
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE tenant=?1 AND id=?2)",
            params![tenant.as_str(), id.as_str()],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::NotFound);
        }
        let mut statement = connection.prepare("SELECT sequence,event,created_at,payload FROM audit WHERE tenant=?1 AND job_id=?2 AND sequence>?3
            AND created_at>?4 ORDER BY sequence LIMIT ?5")?;
        let rows = statement.query_map(
            params![
                tenant.as_str(),
                id.as_str(),
                after,
                now.saturating_sub(self.policy.audit_ttl_ms),
                limit
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        rows.map(|row| {
            let (sequence, event, created_at, payload) = row?;
            Ok(AuditEvent {
                sequence,
                event,
                created_at,
                payload: payload.map(|v| CanonicalJson::parse(&v)).transpose()?,
            })
        })
        .collect()
    }

    /// Metadata cleanup is transactional. Artifact bytes remain charged until
    /// the deletion outbox is acknowledged after a durable filesystem unlink.
    pub fn cleanup(&self) -> Result<CleanupSummary, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let results_expired = tx.execute("UPDATE jobs SET state='expired',stage='expired',result=NULL,body=NULL,context=NULL,updated_at=?1
            WHERE state IN ('succeeded','failed','cancelled') AND result_expires_at<=?1", [now])?;
        tx.execute("DELETE FROM dedupe WHERE expires_at<=?1", [now])?;
        tx.execute("DELETE FROM job_inputs WHERE job_id IN (SELECT id FROM jobs WHERE state NOT IN ('queued','running'))",[])?;
        let artifacts_queued = tx.execute(
            include_str!("../sql/portable/queue_expired_artifacts.sql"),
            [now],
        )?;
        let audits_deleted = tx.execute(
            "DELETE FROM audit WHERE created_at<=?1",
            [now.saturating_sub(self.policy.audit_ttl_ms)],
        )?;
        private_fill::cleanup(&tx, now)?;
        private_preview::cleanup(&tx, now)?;
        private_audit::cleanup(&tx, now)?;
        suggestions::cleanup(&tx, now, self.policy.audit_ttl_ms)?;
        tx.execute(
            include_str!("../sql/portable/gc_attempts.sql"),
            [now.saturating_sub(self.policy.audit_ttl_ms)],
        )?;
        let jobs_deleted = tx.execute(
            include_str!("../sql/portable/gc_jobs.sql"),
            [now.saturating_sub(self.policy.audit_ttl_ms)],
        )?;
        commit_transaction(tx)?;
        Ok(CleanupSummary {
            results_expired,
            artifacts_queued,
            audits_deleted,
            jobs_deleted,
        })
    }

    pub fn artifact_deletions(&self, limit: u32) -> Result<Vec<ArtifactDeletion>, Error> {
        self.artifact_deletions_after(None, limit)
    }
    /// A round-robin page, including wraparound, for time-limited GC passes.
    pub fn artifact_deletions_after(
        &self,
        after: Option<&lomcp_workspace::ArtifactId>,
        limit: u32,
    ) -> Result<Vec<ArtifactDeletion>, Error> {
        page_limit(0, limit)?;
        let connection = self.connection()?;
        let mut statement = connection.prepare("SELECT tenant,id FROM artifact_deletions ORDER BY (id>coalesce(?1,'')) DESC,id LIMIT ?2")?;
        let rows = statement.query_map(params![after.map(|id| id.as_str()), limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (tenant, id) = row?;
            Ok(ArtifactDeletion {
                tenant: TenantId::parse(tenant)?,
                id: lomcp_workspace::ArtifactId::parse(id)?,
            })
        })
        .collect()
    }

    /// The store performs the unlink itself; callers cannot release quota by
    /// acknowledging an artifact whose bytes have not actually been removed.
    pub fn delete_artifact(&self, deletion: &ArtifactDeletion) -> Result<(), Error> {
        self.delete_artifact_with_budget(deletion, &IoBudget::new(Duration::from_secs(60)))
    }
    pub fn delete_artifact_with_budget(
        &self,
        deletion: &ArtifactDeletion,
        budget: &IoBudget,
    ) -> Result<(), Error> {
        let _deadline = crate::database::MetadataDeadline::enter(budget);
        self.workspace.check_io(budget)?;
        let exists: bool = self.connection()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifact_deletions WHERE tenant=?1 AND id=?2)",
            params![deletion.tenant.as_str(), deletion.id.as_str()],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::NotFound);
        }
        if storage::has_object_fence(&*self.connection()?, &deletion.tenant, &deletion.id)? {
            return Err(Error::Corrupt);
        }
        let receipt = self
            .workspace
            .tenant_with_budget(&deletion.tenant, budget)?
            .delete_artifact(&deletion.id)?;
        if !self.workspace.owns_deletion(&deletion.tenant, &receipt) || receipt.id() != &deletion.id
        {
            return Err(Error::Corrupt);
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The immutable ID cannot be republished. Another cleaner may have
        // removed the same file/row; both paths are safe and release quota only
        // after unlink+directory fsync, without holding a writer lock over I/O.
        tx.execute(
            "DELETE FROM artifacts WHERE tenant=?1 AND id=?2 AND EXISTS(SELECT 1 FROM artifact_deletions d WHERE d.id=artifacts.id)",
            params![deletion.tenant.as_str(), deletion.id.as_str()],
        )?;
        commit_transaction(tx)?;
        Ok(())
    }

    /// CAS bytes must already be durably published. Reading them here verifies
    /// digest and size, rather than trusting a caller-supplied size for quotas.
    pub fn register_template(
        &self,
        tenant: &TenantId,
        alias: &InboxName,
        digest: &Digest,
        max_bytes: usize,
    ) -> Result<(), Error> {
        if self.workspace.is_remote() {
            return Err(Error::Invalid("remote template requires reserved import"));
        }
        let bytes = self.workspace.tenant(tenant)?.read_cas(digest, max_bytes)?;
        let size = bytes.len() as u64;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT size FROM cas_objects WHERE tenant=?1 AND digest=?2",
                params![tenant.as_str(), digest.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(old_size) = existing {
            if to_u64(old_size)? != size {
                return Err(Error::Corrupt);
            }
        } else {
            storage_capacity(&tx, &self.policy, tenant, size)?;
            tx.execute(
                "INSERT INTO cas_objects(tenant,digest,size,created_at) VALUES(?1,?2,?3,?4)",
                params![tenant.as_str(), digest.as_str(), to_i64(size)?, now],
            )?;
        }
        tx.execute(
            include_str!("../sql/portable/alias_rebind.sql"),
            params![digest.as_str(), now, tenant.as_str(), alias.as_str()],
        )?;
        tx.execute(
            include_str!("../sql/portable/alias_insert_if_absent.sql"),
            params![
                tenant.as_str(),
                alias.as_str(),
                digest.as_str(),
                now,
                tenant.as_str(),
                alias.as_str()
            ],
        )?;
        commit_transaction(tx)?;
        Ok(())
    }

    pub fn resolve_template(&self, tenant: &TenantId, alias: &InboxName) -> Result<Digest, Error> {
        let connection = self.connection()?;
        let digest: Option<String> = connection
            .query_row(
                "SELECT digest FROM template_aliases WHERE tenant=?1 AND alias=?2",
                params![tenant.as_str(), alias.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(Digest::parse(digest.ok_or(Error::NotFound)?)?)
    }

    /// Stable keyset pages. Cursors are validated IDs, and every query includes
    /// the authenticated tenant. Only IDs are selected here; result JSON is not
    /// materialized while listing a queue.
    pub fn list_jobs(
        &self,
        tenant: &TenantId,
        after: Option<&JobId>,
        limit: u32,
    ) -> Result<Vec<JobId>, Error> {
        if !(1..=100).contains(&limit) {
            return Err(Error::Invalid("page limit"));
        }
        let connection = self.connection()?;
        let mut query = connection
            .prepare("SELECT id FROM jobs WHERE tenant=?1 AND id>?2 ORDER BY id LIMIT ?3")?;
        let rows = query.query_map(
            params![tenant.as_str(), after.map_or("", JobId::as_str), limit],
            |r| r.get::<_, String>(0),
        )?;
        rows.map(|row| JobId::parse(row?)).collect()
    }

    pub fn list_templates(
        &self,
        tenant: &TenantId,
        after: Option<&InboxName>,
        limit: u32,
    ) -> Result<Vec<(InboxName, Digest)>, Error> {
        if !(1..=100).contains(&limit) {
            return Err(Error::Invalid("page limit"));
        }
        let connection = self.connection()?;
        let mut query = connection.prepare("SELECT alias,digest FROM template_aliases WHERE tenant=?1 AND alias>?2 ORDER BY alias LIMIT ?3")?;
        let rows = query.query_map(
            params![tenant.as_str(), after.map_or("", InboxName::as_str), limit],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        rows.map(|row| {
            let (alias, digest) = row?;
            Ok((InboxName::parse(alias)?, Digest::parse(digest)?))
        })
        .collect()
    }

    pub fn artifact_by_id(
        &self,
        tenant: &TenantId,
        id: &lomcp_workspace::ArtifactId,
    ) -> Result<ArtifactView, Error> {
        // Do not nest connection locks. Resolve the owning job, then repeat the
        // expiry/state checks in artifact(), which remain authoritative.
        let job = {
            let connection = self.connection()?;
            connection
                .query_row(
                    "SELECT job_id FROM artifacts WHERE tenant=?1 AND id=?2",
                    params![tenant.as_str(), id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .ok_or(Error::NotFound)?
        };
        self.artifact(tenant, &JobId::parse(job)?)
    }

    /// Reuse only a successful unexpired analysis with the exact immutable
    /// input, source revision, policy/schema context and complete options body.
    pub fn lookup_analysis(
        &self,
        tenant: &TenantId,
        input: &Digest,
        engine: &Digest,
        context: &CanonicalJson,
        body: &CanonicalJson,
    ) -> Result<Option<CanonicalJson>, Error> {
        let connection = self.connection()?;
        let now = self.now()?;
        let value:Option<String> = connection.query_row("SELECT result FROM jobs WHERE tenant=?1 AND input_digest=?2 AND engine_revision=?3 AND context=?4 AND body=?5 AND operation='analyze' AND state='succeeded' AND result_expires_at>?6 ORDER BY finished_at DESC,id DESC LIMIT 1",
            params![tenant.as_str(), input.as_str(), engine.as_str(), context.as_str(), body.as_str(), now], |row| row.get(0)).optional()?;
        value.map(|s| CanonicalJson::parse(&s)).transpose()
    }

    fn connection(&self) -> Result<ConnectionGuard<'_>, Error> {
        let activity = PhaseScope::enter(IoPhase::MetadataLock);
        let connection = crate::database::lock_metadata_mutex(
            &self.connection,
            self.metadata_shutdown.as_deref(),
        )
        .map_err(|error| {
            if error == crate::database::ExternalDatabaseError::Closed {
                Error::Corrupt
            } else {
                Error::Database(DbError::from(error))
            }
        })?;
        drop(activity);
        Ok(ConnectionGuard {
            connection,
            _activity: PhaseScope::enter(IoPhase::MetadataSql),
        })
    }
    fn next_id(&self) -> Result<JobId, Error> {
        let mut generator = self.generator.lock().map_err(|_| Error::Corrupt)?;
        Ok(JobId::generated(generator.generate().unwrap_or_else(
            |overflow| overflow.commit_overflow_increment(),
        )))
    }
    fn now(&self) -> Result<i64, Error> {
        let now = self.clock.now_ms();
        if now < 0 {
            return Err(Error::Invalid("clock"));
        }
        Ok(now)
    }
}

fn request_hash(request: &Submission) -> String {
    let mut hasher = Sha256::new();
    for field in [
        "lomcp-job-v1",
        request.tenant.as_str(),
        request.operation.as_str(),
        request.input_digest.as_str(),
        request.engine_revision.as_str(),
        request.context.as_str(),
        request.body.as_str(),
        &request.timeout_ms.to_string(),
        &request.reserve_bytes.to_string(),
    ] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn bound_request_hash(base: String, authorization: Option<&Digest>) -> String {
    let Some(authorization) = authorization else {
        return base;
    };
    let mut hasher = Sha256::new();
    for field in [
        "lomcp-private-fill-intent/v1",
        base.as_str(),
        authorization.as_str(),
    ] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn storage_capacity(
    tx: &Transaction<'_>,
    policy: &StorePolicy,
    tenant: &TenantId,
    additional: u64,
) -> Result<(), Error> {
    let (global, local): (i64, i64) = tx.query_row(
        include_str!("../sql/portable/storage_usage.sql"),
        [tenant.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if to_u64(global)?.saturating_add(additional) > policy.max_storage_bytes
        || to_u64(local)?.saturating_add(additional) > policy.max_tenant_storage_bytes
    {
        return Err(Error::Capacity);
    }
    Ok(())
}

fn external_authority_sha256(workspace: &Workspace) -> Result<String, Error> {
    let storage = workspace.storage_config();
    let fingerprint = storage.fingerprint()?;
    let mut hash = Sha256::new();
    hash.update(b"lomcp-external-authority/v1\0");
    hash.update(storage.backend().as_bytes());
    hash.update([0]);
    hash.update(fingerprint.as_str().as_bytes());
    if !workspace.is_remote() {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let path = workspace.database_path();
            let bytes = path.as_os_str().as_bytes();
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
        #[cfg(not(unix))]
        return Err(Error::Corrupt);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// WAL initialization is idempotent but lock promotion can bypass SQLite's
/// busy handler. Retry only this pragma, within both the caller's IO budget and
/// the existing five-second lock limit; never retry DML or uncertain commits.
fn initialize_wal(connection: &rusqlite::Connection, budget: &IoBudget) -> Result<(), Error> {
    budget.check()?;
    // Keep the lock limit independent from the caller's exact deadline. A
    // reconstructed, capped deadline can expire nanoseconds before IoBudget
    // and incorrectly classify its expiry as DatabaseBusy instead of timeout.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    connection.busy_timeout(Duration::ZERO)?;
    let result = (|| {
        loop {
            budget.check()?;
            match connection.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0))
            {
                Ok(mode) if mode == "wal" => return Ok(()),
                Ok(_) => return Err(Error::Corrupt),
                Err(error) => {
                    budget.check()?;
                    let retryable = matches!(error, rusqlite::Error::SqliteFailure(code, _)
                        if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked));
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if !retryable || remaining.is_zero() {
                        return Err(error.into());
                    }
                    std::thread::sleep(
                        remaining
                            .min(budget.remaining()?)
                            .min(Duration::from_millis(5)),
                    );
                }
            }
        }
    })();
    connection.busy_timeout(Duration::from_secs(5))?;
    result
}

fn fence(tx: &Transaction<'_>, lease: &Lease, owner: &str, now: i64) -> Result<(), Error> {
    let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE tenant=?1 AND id=?2 AND lease_token=?3 AND owner=?4 AND state='running' AND lease_until>?5)",
        params![lease.tenant.as_str(),lease.id.as_str(),lease.token,owner,now], |r| r.get(0))?;
    if !valid {
        return Err(Error::StaleLease);
    }
    Ok(())
}

struct AttemptRef<'a> {
    tenant: &'a TenantId,
    id: &'a JobId,
    attempt: u32,
}

fn finish_failure(
    tx: &Transaction<'_>,
    target: AttemptRef<'_>,
    code: &str,
    retry: bool,
    now: i64,
    policy: &StorePolicy,
) -> Result<JobState, Error> {
    let AttemptRef {
        tenant,
        id,
        attempt,
    } = target;
    let network_seen = suggestions::close_calls(tx, tenant, id, now)?;
    let code = if network_seen
        && (retry
            || matches!(
                code,
                "WORKER_LOST" | "WORKER_CRASHED" | "TEMPORARILY_UNAVAILABLE"
            )) {
        FailureCode::SuggestionUncertain.as_str()
    } else {
        code
    };
    let retry = retry && !network_seen;
    if retry {
        tx.execute("UPDATE jobs SET state='queued',stage='queued',error_code=?1,available_at=?2,updated_at=?2,lease_token=NULL,owner=NULL,lease_until=NULL WHERE id=?3",
            params![code,now,id.as_str()])?;
    } else {
        tx.execute("UPDATE jobs SET state='failed',stage='failed',error_code=?1,finished_at=?2,result_expires_at=?3,updated_at=?2,
            reserved_bytes=0,lease_token=NULL,owner=NULL,lease_until=NULL WHERE id=?4", params![code,now,time_after(now,policy.result_ttl_ms)?,id.as_str()])?;
    }
    end_attempt(tx, id.as_str(), attempt, code, now)?;
    audit(
        tx,
        tenant,
        id,
        if retry { "retry_queued" } else { "failed" },
        None,
        now,
    )?;
    Ok(if retry {
        JobState::Queued
    } else {
        JobState::Failed
    })
}

fn end_attempt(
    tx: &Transaction<'_>,
    id: &str,
    attempt: u32,
    outcome: &str,
    now: i64,
) -> Result<(), Error> {
    if tx.execute("UPDATE attempts SET ended_at=?1,outcome=?2 WHERE job_id=?3 AND attempt=?4 AND ended_at IS NULL", params![now,outcome,id,attempt])? != 1 { return Err(Error::Corrupt); }
    Ok(())
}

fn audit(
    tx: &Transaction<'_>,
    tenant: &TenantId,
    id: &JobId,
    event: &str,
    payload: Option<&str>,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO audit(sequence,tenant,job_id,event,payload,created_at)
         SELECT coalesce(max(sequence),0)+1,?1,?2,?3,?4,?5 FROM audit WHERE job_id=?2",
        params![tenant.as_str(), id.as_str(), event, payload, now],
    )?;
    Ok(())
}
fn time_after(now: i64, duration: i64) -> Result<i64, Error> {
    now.checked_add(duration)
        .ok_or(Error::Invalid("clock range"))
}
fn operation_parse(op: &str) -> Result<Operation, Error> {
    match op {
        "analyze" => Ok(Operation::Analyze),
        "fill" => Ok(Operation::Fill),
        "document" => Ok(Operation::Document),
        _ => Err(Error::Corrupt),
    }
}
fn page_limit(after: i64, limit: u32) -> Result<(), Error> {
    if after < 0 || !(1..=1000).contains(&limit) {
        Err(Error::Invalid("page bounds"))
    } else {
        Ok(())
    }
}

fn to_u64(value: i64) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::Corrupt)
}
fn to_i64(value: u64) -> Result<i64, Error> {
    i64::try_from(value).map_err(|_| Error::Invalid("byte budget"))
}
