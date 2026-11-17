//! Opaque process-local handles for the private suggestion cache.
use crate::JobId;
use lomcp_workspace::{Digest, TenantId};
use std::time::Duration;
use zeroize::Zeroizing;

pub struct PrivateSuggestionCacheBinding {
    pub(crate) execution_digest: Digest,
    pub(crate) batch: u32,
    pub(crate) request_digest: Digest,
}
impl PrivateSuggestionCacheBinding {
    pub fn new(
        execution_digest: Digest,
        batch: u32,
        request_digest: Digest,
    ) -> Result<Self, crate::Error> {
        if batch > 63 {
            return Err(crate::Error::Invalid("private cache batch"));
        }
        Ok(Self {
            execution_digest,
            batch,
            request_digest,
        })
    }
}

/// A verified private decoded response. It is deliberately neither printable,
/// serializable, cloneable nor constructible by an external caller.
///
/// ```compile_fail
/// fn need<T: std::fmt::Debug>() {} need::<lomcp_job_store::PrivateSuggestionCacheHit>();
/// ```
/// ```compile_fail
/// fn need<T: serde::Serialize>() {} need::<lomcp_job_store::PrivateSuggestionCacheHit>();
/// ```
/// ```compile_fail
/// fn need<T: Clone>() {} need::<lomcp_job_store::PrivateSuggestionCacheHit>();
/// ```
pub struct PrivateSuggestionCacheHit {
    pub(crate) cache_digest: Digest,
    pub(crate) blob_id: String,
    pub(crate) payload_digest: Digest,
    pub(crate) request_digest: Digest,
    pub(crate) decoded: Zeroizing<String>,
    pub(crate) expires_at: i64,
}
impl PrivateSuggestionCacheHit {
    pub fn decoded_response(&self) -> &str {
        &self.decoded
    }
}

/// Exclusive claim committed before token reservation or network admission.
/// Dropping the value does not implicitly mutate durable state.
///
/// ```compile_fail
/// fn need<T: std::fmt::Debug>() {} need::<lomcp_job_store::PrivateSuggestionCacheClaim>();
/// ```
/// ```compile_fail
/// fn need<T: serde::Serialize>() {} need::<lomcp_job_store::PrivateSuggestionCacheClaim>();
/// ```
/// ```compile_fail
/// fn need<T: Clone>() {} need::<lomcp_job_store::PrivateSuggestionCacheClaim>();
/// ```
pub struct PrivateSuggestionCacheClaim {
    pub(crate) cache_digest: Digest,
    pub(crate) tenant: TenantId,
    pub(crate) job: JobId,
    pub(crate) attempt: u32,
    pub(crate) token: String,
    pub(crate) owner: String,
}

pub enum PrivateSuggestionCacheProbe {
    Hit(PrivateSuggestionCacheHit),
    Claimed(PrivateSuggestionCacheClaim),
    Pending { retry_after: Duration },
}
