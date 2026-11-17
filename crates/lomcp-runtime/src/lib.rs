//! Native computations run in killable child processes. This boundary is not
//! the LibreOffice sandbox: office execution requires the Firecracker provider.
mod block_edit_report;
mod computation;
mod edit_report;
mod io;
mod lifecycle;
pub use io::{IoActivitySnapshot, IoOperation, IoSnapshot, OwnedSubmission};
mod native;
pub use lifecycle::{ShutdownFailure, ShutdownReason, ShutdownWait};
mod service;
mod suggestions;
mod wire;
pub use native::{Cancellation, NativeSupervisor, WorkerRequest, WorkerResult, worker_main};
pub use service::{
    NativeSubmission, Runtime, SuggestedFillSubmission, SuggestionGenerateSubmission,
    SuggestionPreviewSubmission,
};
pub use suggestions::{SuggestionExecution, SuggestionPreview};

pub const ENGINE_REVISION: &str = env!("LOMCP_ENGINE_REVISION");
pub const MAX_OUTPUT_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("native worker capacity exhausted")]
    Capacity,
    #[error("operation cancelled")]
    Cancelled,
    #[error("operation timed out")]
    Timeout,
    #[error("native worker protocol error")]
    Protocol,
    #[error("native worker process failed")]
    WorkerCrashed,
    #[error("invalid native worker request")]
    InvalidInput,
    #[error("native engine rejected input [{0}]")]
    Engine(&'static str),
    #[error("worker I/O error")]
    Io(#[from] std::io::Error),
    #[error("persistent job operation failed")]
    Store(#[from] lomcp_job_store::Error),
    #[error("suggestion execution failed [{0}]")]
    Suggestion(#[from] lomcp_suggest::Error),
    #[error("workspace operation failed")]
    Workspace(#[from] lomcp_workspace::Error),
    #[error("service is shutting down")]
    ShuttingDown,
    #[error("service shutdown failed")]
    Shutdown(ShutdownFailure),
}

impl Error {
    /// Stable service lifecycle diagnostics; no SDK details or private paths.
    pub fn service_code(&self) -> &'static str {
        match self {
            Self::Workspace(error) | Self::Store(lomcp_job_store::Error::Workspace(error)) => {
                match error {
                    lomcp_workspace::Error::StorageUnavailable => "STORAGE_UNAVAILABLE",
                    lomcp_workspace::Error::StorageUncertain => "STORAGE_UNCERTAIN",
                    lomcp_workspace::Error::StorageIdentity => "STORAGE_IDENTITY",
                    lomcp_workspace::Error::Integrity => "STORAGE_INTEGRITY",
                    lomcp_workspace::Error::InUse => "WORKSPACE_IN_USE",
                    _ => "WORKSPACE_UNAVAILABLE",
                }
            }
            Self::Store(_) => "JOB_STORE_UNAVAILABLE",
            Self::InvalidInput => "INVALID_CONFIGURATION",
            Self::Timeout => "SHUTDOWN_TIMEOUT",
            Self::Shutdown(failure) => match failure.reason {
                ShutdownReason::Deadline => "SHUTDOWN_TIMEOUT",
                ShutdownReason::TaskFailed => "SHUTDOWN_TASK_FAILED",
                ShutdownReason::MetadataFailed => "SHUTDOWN_METADATA_FAILED",
            },
            _ => "SERVICE_FAILED",
        }
    }
    pub fn shutdown_failure(&self) -> Option<&ShutdownFailure> {
        if let Self::Shutdown(failure) = self {
            Some(failure)
        } else {
            None
        }
    }
    pub fn store_startup_diagnostic(&self) -> Option<(&'static str, &'static str)> {
        if let Self::Store(error) = self {
            error.startup_diagnostic()
        } else {
            None
        }
    }
}
