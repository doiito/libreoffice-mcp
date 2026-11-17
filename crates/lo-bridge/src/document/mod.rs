//! Authenticated remote document protocol. Transport success does not prove
//! that LibreOffice is installed or that a remote VM has been reclaimed.
mod client;
mod credentials;
mod model;

pub use client::{Client, Discovery, Timeouts, Upload};
pub use model::{
    Binding, Capabilities, CleanupProof, File, JobId, Key, Output, Policy, Request, Run, Scope,
    State, Status, Submitted,
};

pub const PROTOCOL: &str = "osv-document/v2";
pub const BROKER_HEADER: &str = "X-Document-Broker-ID";
pub const TENANT_HEADER: &str = "X-Document-Tenant-Scope";
pub const CONTENT_TYPE: &str = "application/vnd.osv.document-stream";
pub const INPUT_FILE_LIMIT: u64 = 50 << 20;
pub const INPUT_TOTAL_LIMIT: u64 = 64 << 20;
pub const OUTPUT_TOTAL_LIMIT: u64 = 512 << 20;
pub const CHUNK_LIMIT: u64 = 1 << 20;
pub const JSON_LIMIT: usize = 256 << 10;

/// Deliberately contains no underlying HTTP/TLS error, response body, URL,
/// filesystem path, credential, argument or document text.
#[derive(Debug, thiserror::Error, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    #[error("invalid sandbox client configuration or credential")]
    Config,
    #[error("document operation requires a pinned broker and tenant scope")]
    Unpinned,
    #[error("invalid document request")]
    InvalidRequest,
    #[error("sandbox transport failed; remote execution is unresolved")]
    Transport,
    #[error("sandbox response violates the document protocol")]
    Protocol,
    #[error("sandbox access unauthorized")]
    Unauthorized,
    #[error("sandbox document job not found; this is not cleanup proof")]
    NotFound,
    #[error("sandbox idempotency conflict")]
    Conflict,
    #[error("sandbox runtime changed")]
    RuntimeMismatch,
    #[error("sandbox broker identity changed")]
    BrokerMismatch,
    #[error("sandbox authenticated tenant scope changed")]
    ScopeMismatch,
    #[error("sandbox submission fenced")]
    SubmissionCancelled,
    #[error("sandbox capacity exhausted")]
    Busy,
    #[error("sandbox service unavailable")]
    Unavailable,
    #[error("artifact output could not be written")]
    Output,
}
