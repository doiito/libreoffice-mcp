//! Shared, bounded office-operation scheduler. The actual document provider is
//! the required Firecracker/KVM/Linux sandbox adapter (ADR-0012). This crate's
//! scheduler tests do not constitute real LO or microVM execution evidence.
pub mod document;
mod pool;
pub use pool::{Cancellation, CombinedCancellation, PoolStats, Scheduler as ExecutionPool};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("sandbox document capability unavailable")]
    Unavailable,
    #[error("office execution queue or byte budget exhausted")]
    Capacity,
    #[error("operation cancelled")]
    Cancelled,
    #[error("office operation timed out")]
    Timeout,
    #[error("office operation failed")]
    ProcessFailed,
    #[error("worker supervision failed")]
    Supervisor,
    #[error("invalid office configuration")]
    Config(#[from] lomcp_config::Error),
}
