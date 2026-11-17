//! Cost ledger inputs and opaque, process-local network admission handles.
use crate::{Error, JobId};
use lomcp_workspace::{Digest, TenantId};

#[derive(Debug, Clone, Copy)]
pub struct SuggestionBudgetPolicy {
    pub max_job_tokens: u64,
    pub daily_tokens: u64,
    pub max_retained_calls_global: u32,
    pub max_retained_calls_per_tenant: u32,
}
impl Default for SuggestionBudgetPolicy {
    fn default() -> Self {
        Self {
            max_job_tokens: 32768,
            daily_tokens: 1_000_000,
            max_retained_calls_global: 100_000,
            max_retained_calls_per_tenant: 10_000,
        }
    }
}
impl SuggestionBudgetPolicy {
    pub fn validate(self) -> Result<(), Error> {
        if !(1..=10_000_000).contains(&self.max_job_tokens)
            || !(1..=1_000_000_000_000).contains(&self.daily_tokens)
            || !(1..=100_000).contains(&self.max_retained_calls_global)
            || !(1..=self.max_retained_calls_global).contains(&self.max_retained_calls_per_tenant)
        {
            return Err(Error::Invalid("suggestion budget policy"));
        }
        Ok(())
    }
}

pub struct SuggestionCallRequest {
    pub execution_digest: Digest,
    pub request_digest: Digest,
    pub batch: u32,
    pub attempt: u32,
    pub reserved_tokens: u64,
}

pub(crate) struct CallIdentity {
    pub audit_required: bool,
    pub id: String,
    pub tenant: TenantId,
    pub job: JobId,
    pub attempt: u32,
    pub token: String,
    pub owner: String,
}

/// A committed, unsent reservation. Dropping it never refunds implicitly.
/// It cannot be cloned, deserialized or reconstructed from a database row.
pub struct SuggestionReservation(pub(crate) CallIdentity);
/// Returned only after durable network admission. Keep until receipt/unknown.
pub struct SentSuggestionCall(pub(crate) CallIdentity);
impl SuggestionReservation {
    pub fn id(&self) -> &str {
        &self.0.id
    }
}
impl SentSuggestionCall {
    pub fn id(&self) -> &str {
        &self.0.id
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct SuggestionUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}
impl SuggestionUsage {
    pub(crate) fn total(self) -> Result<u64, Error> {
        self.input_tokens
            .checked_add(self.output_tokens)
            .filter(|n| (1..=10_000_000).contains(n))
            .ok_or(Error::Invalid("suggestion usage"))
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SuggestionUnknownReason {
    Timeout,
    Transport,
    Cancelled,
    Interrupted,
    Protocol,
    OutputLimit,
}
impl SuggestionUnknownReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Transport => "transport",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Protocol => "protocol",
            Self::OutputLimit => "output_limit",
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct SuggestionBudgetView {
    pub job_charged_tokens: u64,
    pub job_token_limit: u64,
    pub current_day_charged_tokens: u64,
    pub current_day_token_limit: Option<u64>,
    pub preview_only: bool,
    pub network_seen: bool,
    pub pending_calls: u32,
    pub unknown_calls: u32,
}
