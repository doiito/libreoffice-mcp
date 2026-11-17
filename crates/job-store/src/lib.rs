//! Transactional durable job lifecycle. Only the runtime may construct validated
//! submissions; tenant context must come from its authentication boundary.
mod database;
mod inspection;
mod json;
mod migration;
mod model;
mod private_audit;
mod private_cache;
mod private_fill;
mod private_preview;
mod private_receipt;
mod store;
mod suggestions;
pub use database::{
    CompiledStatement, DatabaseAdapterError, DatabaseBackend, DatabaseValue, DatabaseValueKind,
    DbError as DatabaseError, ExternalDatabaseConnection, ExternalDatabaseError,
    ExternalDatabaseHealth, ExternalQueryResult, ExternalTransaction, compile_statement,
};
pub use inspection::{MetadataSchemaInspection, inspect_metadata_schema};
pub use json::CanonicalJson;
pub use model::*;
pub use private_audit::*;
pub use private_cache::*;
pub use private_fill::*;
pub use private_preview::*;
pub use private_receipt::*;
pub use store::{JobStore, PrivateSuggestionAudit};
pub use suggestions::*;

pub const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
/// SQLite job metadata format supported by this application binary.
pub const METADATA_SCHEMA_VERSION: i64 = store::COMPILED_METADATA_SCHEMA_VERSION;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("job or artifact not found")]
    NotFound,
    #[error("job result has expired")]
    Expired,
    #[error("idempotency key is already bound to a different request")]
    IdempotencyConflict,
    #[error("document name or revision conflicts with the request")]
    DocumentConflict,
    #[error("queue or storage capacity exhausted")]
    Capacity,
    #[error("suggestion token budget exhausted; preview only")]
    SuggestionBudget,
    #[error("suggestion call conflicts with its persisted identity or state")]
    SuggestionConflict,
    #[error("suggestion calls are still pending")]
    SuggestionPending,
    #[error("lease is stale, cancelled or expired")]
    StaleLease,
    #[error("database schema or stored data is unsupported or corrupt")]
    Corrupt,
    #[error("store policy differs from the policy persisted for this workspace")]
    PolicyMismatch,
    #[error("database operation failed")]
    Database(#[from] DatabaseError),
    #[error("database startup failed during {stage}")]
    DatabaseStartup {
        stage: &'static str,
        #[source]
        source: DatabaseError,
    },
    #[error("workspace operation failed")]
    Workspace(#[from] lomcp_workspace::Error),
}

impl Error {
    /// Fixed startup metadata for operator diagnostics; never includes SQL,
    /// connection strings, credentials, or backend error messages.
    pub fn startup_diagnostic(&self) -> Option<(&'static str, &'static str)> {
        let Self::DatabaseStartup { stage, source } = self else {
            return None;
        };
        let category = match source {
            DatabaseError::QueryReturnedNoRows => "no_rows",
            DatabaseError::TypeMismatch => "type_mismatch",
            DatabaseError::IntegralValueOutOfRange => "integer_range",
            DatabaseError::Busy => "busy",
            DatabaseError::Conflict => "conflict",
            DatabaseError::Timeout => "timeout",
            DatabaseError::Corrupt => "corrupt",
            DatabaseError::Unavailable => "unavailable",
        };
        Some((stage, category))
    }

    fn database_startup(stage: &'static str, error: Self) -> Self {
        match error {
            Self::Database(source) => Self::DatabaseStartup { stage, source },
            other => other,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}
