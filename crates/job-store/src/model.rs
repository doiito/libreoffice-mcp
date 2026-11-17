use crate::{CanonicalJson, Error};
use lomcp_workspace::{ArtifactId, Digest, DocumentId, DocumentName, TenantId};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StorePolicy {
    pub max_active_jobs: u32,
    pub max_tenant_active_jobs: u32,
    pub max_storage_bytes: u64,
    pub max_tenant_storage_bytes: u64,
    pub lease_ms: i64,
    pub dedupe_ttl_ms: i64,
    pub result_ttl_ms: i64,
    pub artifact_ttl_ms: i64,
    pub audit_ttl_ms: i64,
    pub max_attempts: u32,
}
impl Default for StorePolicy {
    fn default() -> Self {
        let day = 86_400_000;
        Self {
            max_active_jobs: 1024,
            max_tenant_active_jobs: 128,
            max_storage_bytes: 100 * 1024 * 1024 * 1024,
            max_tenant_storage_bytes: 10 * 1024 * 1024 * 1024,
            lease_ms: 30_000,
            dedupe_ttl_ms: day,
            result_ttl_ms: day,
            artifact_ttl_ms: 7 * day,
            audit_ttl_ms: 90 * day,
            max_attempts: 2,
        }
    }
}
impl StorePolicy {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.max_active_jobs == 0
            || self.max_tenant_active_jobs == 0
            || self.max_tenant_active_jobs > self.max_active_jobs
            || self.max_storage_bytes == 0
            || self.max_storage_bytes > (i64::MAX / 4) as u64
            || self.max_tenant_storage_bytes == 0
            || self.max_tenant_storage_bytes > self.max_storage_bytes
            || !(100..=3_600_000).contains(&self.lease_ms)
            || [
                self.dedupe_ttl_ms,
                self.result_ttl_ms,
                self.artifact_ttl_ms,
                self.audit_ttl_ms,
            ]
            .iter()
            .any(|v| !(1..=31_536_000_000).contains(v))
            || self.audit_ttl_ms < self.result_ttl_ms
            || self.audit_ttl_ms < self.dedupe_ttl_ms
            || !(1..=2).contains(&self.max_attempts)
        {
            return Err(Error::Invalid("store policy"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Analyze,
    Fill,
    Document,
}
impl Operation {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Analyze => "analyze",
            Self::Fill => "fill",
            Self::Document => "document",
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Expired,
}
impl JobState {
    pub(crate) fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "expired" => Ok(Self::Expired),
            _ => Err(Error::Corrupt),
        }
    }
}

/// A request already validated against the operation's schema by the runtime.
/// The hash includes the tool/schema/policy/prompt revisions in `context`, as
/// well as the tenant, input digest, operation, engine revision and exact body.
pub struct Submission {
    pub tenant: TenantId,
    pub operation: Operation,
    pub input_digest: Digest,
    pub engine_revision: Digest,
    pub context: CanonicalJson,
    pub body: CanonicalJson,
    pub idempotency_key: Option<String>,
    pub reserve_bytes: u64,
    pub timeout_ms: i64,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct JobId(String);
impl JobId {
    pub fn parse(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if value.strip_prefix("job_").is_some_and(|id| {
            id.len() == 26 && ulid::Ulid::from_string(id).is_ok_and(|v| v.to_string() == id)
        }) {
            Ok(Self(value))
        } else {
            Err(Error::Invalid("job ID"))
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub(crate) fn generated(value: ulid::Ulid) -> Self {
        Self(format!("job_{value}"))
    }
}
impl TryFrom<String> for JobId {
    type Error = Error;
    fn try_from(value: String) -> Result<Self, Error> {
        Self::parse(value)
    }
}
impl From<JobId> for String {
    fn from(value: JobId) -> Self {
        value.0
    }
}

#[derive(Debug, Clone)]
pub struct Enqueued {
    pub id: JobId,
    pub reused: bool,
}

/// Only a successful claim creates this fencing token. It is deliberately not
/// serializable or constructible from a client-provided job ID.
#[derive(Clone)]
pub struct Lease {
    pub(crate) tenant: TenantId,
    pub(crate) id: JobId,
    pub(crate) token: String,
    pub(crate) attempt: u32,
    pub operation: Operation,
    pub input_digest: Digest,
    pub engine_revision: Digest,
    pub body: CanonicalJson,
    pub context: CanonicalJson,
    pub timeout_ms: i64,
    pub reserve_bytes: u64,
}
impl Lease {
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }
    pub fn id(&self) -> &JobId {
        &self.id
    }
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

#[derive(Debug, Clone)]
pub struct JobView {
    pub id: JobId,
    pub state: JobState,
    pub operation: Operation,
    pub created_at: i64,
    pub updated_at: i64,
    pub attempt: u32,
    pub stage: String,
    pub error_code: Option<String>,
    pub result: Option<CanonicalJson>,
    pub result_expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtifactView {
    pub id: ArtifactId,
    #[serde(rename = "sha256")]
    pub digest: Digest,
    #[serde(rename = "size_bytes")]
    pub size: u64,
    pub media_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocumentView {
    pub id: DocumentId,
    pub name: DocumentName,
    pub revision: u64,
    pub artifact: ArtifactView,
    pub created_at: i64,
    pub updated_at: i64,
}
#[derive(Clone)]
pub enum InputRef {
    Empty,
    Cas(Digest),
    Content(Digest),
    Artifact(ArtifactId),
    Document(DocumentId),
}
#[derive(Clone)]
pub enum WriteTarget {
    New(DocumentName),
    Save {
        id: DocumentId,
        expected_revision: u64,
    },
}
#[derive(Clone)]
pub struct NativeAdmission {
    pub source: InputRef,
    pub target: Option<WriteTarget>,
}
#[derive(Clone, Serialize)]
pub struct SourceSnapshot {
    pub artifact: ArtifactView,
    pub document_id: Option<DocumentId>,
    pub revision: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub enum FailureCode {
    WorkerLost,
    WorkerCrashed,
    TemporarilyUnavailable,
    Timeout,
    InvalidInput,
    InvalidValue,
    UnsupportedTemplate,
    DocumentConflict,
    UnsupportedDocument,
    OutputLimit,
    EngineFailure,
    StorageUnavailable,
    StorageUncertain,
    StorageIntegrity,
    StorageCapacity,
    SuggestionUncertain,
}
impl FailureCode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::WorkerLost => "WORKER_LOST",
            Self::WorkerCrashed => "WORKER_CRASHED",
            Self::TemporarilyUnavailable => "TEMPORARILY_UNAVAILABLE",
            Self::Timeout => "TIMEOUT",
            Self::InvalidInput => "INVALID_INPUT",
            Self::InvalidValue => "INVALID_VALUE",
            Self::UnsupportedTemplate => "UNSUPPORTED_TEMPLATE",
            Self::DocumentConflict => "DOCUMENT_CONFLICT",
            Self::UnsupportedDocument => "UNSUPPORTED_DOCUMENT",
            Self::OutputLimit => "OUTPUT_LIMIT",
            Self::EngineFailure => "ENGINE_FAILURE",
            Self::StorageUnavailable => "STORAGE_UNAVAILABLE",
            Self::StorageUncertain => "STORAGE_UNCERTAIN",
            Self::StorageIntegrity => "STORAGE_INTEGRITY",
            Self::StorageCapacity => "STORAGE_CAPACITY",
            Self::SuggestionUncertain => "LLM_EXECUTION_UNCERTAIN",
        }
    }
    pub(crate) fn retryable(self) -> bool {
        matches!(
            self,
            Self::WorkerLost | Self::WorkerCrashed | Self::TemporarilyUnavailable
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Stage {
    Loading,
    Computing,
    Publishing,
}
impl Stage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Computing => "computing",
            Self::Publishing => "publishing",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuditEvent {
    pub sequence: i64,
    pub event: String,
    pub created_at: i64,
    pub payload: Option<CanonicalJson>,
}

#[derive(Debug, Clone)]
pub struct ArtifactDeletion {
    pub tenant: TenantId,
    pub id: ArtifactId,
}

#[derive(Debug, Clone, Default)]
pub struct CleanupSummary {
    pub results_expired: usize,
    pub artifacts_queued: usize,
    pub audits_deleted: usize,
    pub jobs_deleted: usize,
}

/// Safe readiness data; contains no path, document text or user values.
#[derive(Debug, Clone)]
pub struct StoreHealth {
    pub backend: &'static str,
    pub schema_version: i64,
    /// SQLite-only durability flags. They are false for external engines;
    /// `quick_check_ok` then represents live transport plus schema attestation.
    pub wal: bool,
    pub full_sync: bool,
    pub foreign_keys: bool,
    pub trusted_schema_disabled: bool,
    pub quick_check_ok: bool,
}
