//! Final suggestion decisions and opaque publication authorization handles.
use crate::{CanonicalJson, Error, JobId};
use lomcp_workspace::{Digest, TenantId};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

pub const PRIVATE_FILL_DECISION_LIMIT: usize = 128 * 1024;
pub(crate) const PRIVATE_FILL_METADATA: u64 = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuggestionFillMode {
    Automatic,
    Confirmed,
}
impl SuggestionFillMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Confirmed => "confirmed",
        }
    }
    pub(crate) fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "automatic" => Ok(Self::Automatic),
            "confirmed" => Ok(Self::Confirmed),
            _ => Err(Error::Corrupt),
        }
    }
}

/// A client decision. It carries private final text and deliberately has no
/// Debug, Clone, Serialize, or Deserialize implementation.
pub struct SuggestionFillDecision {
    pub(crate) tag: String,
    pub(crate) final_value: Zeroizing<String>,
}
impl SuggestionFillDecision {
    pub fn new(tag: impl Into<String>, final_value: impl Into<String>) -> Result<Self, Error> {
        let tag = tag.into();
        let final_value = final_value.into();
        if tag.is_empty()
            || tag.len() > 256
            || !valid_text(&tag)
            || final_value.is_empty()
            || final_value.len() > 32 * 1024
            || !valid_text(&final_value)
        {
            return Err(Error::Invalid("suggestion fill decision"));
        }
        Ok(Self {
            tag,
            final_value: Zeroizing::new(final_value),
        })
    }
}

#[derive(Clone)]
pub struct SuggestionPolicyIdentity {
    pub(crate) revision: String,
    pub(crate) policy_digest: Digest,
    pub(crate) component_digest: Digest,
}
impl SuggestionPolicyIdentity {
    pub fn new(
        revision: impl Into<String>,
        policy_digest: Digest,
        component_digest: Digest,
    ) -> Result<Self, Error> {
        let revision = revision.into();
        if revision.is_empty()
            || revision.len() > 64
            || !revision.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(Error::Invalid("suggestion policy identity"));
        }
        Ok(Self {
            revision,
            policy_digest,
            component_digest,
        })
    }
}

/// Trusted Runtime combines current policy identity with untrusted decisions.
/// The store still derives all candidate/source facts from private evaluation.
pub struct SuggestionFillRequest {
    pub(crate) preview_job: JobId,
    pub(crate) mode: SuggestionFillMode,
    pub(crate) policy: SuggestionPolicyIdentity,
    pub(crate) decisions: Vec<SuggestionFillDecision>,
    request_digest: Digest,
}
impl SuggestionFillRequest {
    pub fn new(
        preview_job: JobId,
        mode: SuggestionFillMode,
        policy: SuggestionPolicyIdentity,
        mut decisions: Vec<SuggestionFillDecision>,
    ) -> Result<Self, Error> {
        if decisions.is_empty() || decisions.len() > 500 {
            return Err(Error::Invalid("suggestion fill decisions"));
        }
        decisions.sort_by(|left, right| left.tag.cmp(&right.tag));
        if decisions.windows(2).any(|pair| pair[0].tag == pair[1].tag) {
            return Err(Error::Invalid("duplicate suggestion fill decision"));
        }
        let mut hash = Sha256::new();
        for field in [
            b"private-fill-request/v1".as_slice(),
            preview_job.as_str().as_bytes(),
            mode.as_str().as_bytes(),
            policy.revision.as_bytes(),
            policy.policy_digest.as_str().as_bytes(),
            policy.component_digest.as_str().as_bytes(),
        ] {
            hash.update((field.len() as u64).to_be_bytes());
            hash.update(field);
        }
        for decision in &decisions {
            for field in [decision.tag.as_bytes(), decision.final_value.as_bytes()] {
                hash.update((field.len() as u64).to_be_bytes());
                hash.update(field);
            }
        }
        let request_digest = Digest::parse(format!("{:x}", hash.finalize()))?;
        Ok(Self {
            preview_job,
            mode,
            policy,
            decisions,
            request_digest,
        })
    }
    pub fn request_digest(&self) -> &Digest {
        &self.request_digest
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum FinalValueSource {
    User,
    Llm,
}
impl FinalValueSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Llm => "llm",
        }
    }
    pub(crate) fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "user" => Ok(Self::User),
            "llm" => Ok(Self::Llm),
            _ => Err(Error::Corrupt),
        }
    }
}

pub(crate) struct AuthorizedDecision {
    pub tag: String,
    pub final_digest: Digest,
    pub source: FinalValueSource,
}

/// Lease-bound private values. It cannot be logged, cloned, or serialized.
pub struct PrivateFillAuthorization {
    pub(crate) tenant: TenantId,
    pub(crate) job: JobId,
    pub(crate) attempt: u32,
    pub(crate) lease_token: String,
    pub(crate) request_digest: Digest,
    pub(crate) input_digest: Digest,
    pub(crate) prompt_version: String,
    pub(crate) llm_values_json: Zeroizing<String>,
    pub(crate) decisions: Vec<AuthorizedDecision>,
}
impl PrivateFillAuthorization {
    pub fn llm_values_json(&self) -> &str {
        &self.llm_values_json
    }

    /// Validate the untrusted child report, then stamp trusted audit identity.
    pub fn validate_and_stamp_report(
        &self,
        report: &mut Value,
    ) -> Result<ValidatedFillAuthorization, Error> {
        let object = report.as_object_mut().ok_or(Error::SuggestionConflict)?;
        if object.get("template_sha256").and_then(Value::as_str) != Some(self.input_digest.as_str())
            || object
                .get("prompt_version")
                .is_none_or(|value| !value.is_null())
            || object.get("job_id").is_none_or(|value| !value.is_null())
        {
            return Err(Error::SuggestionConflict);
        }
        let filled = object
            .get("filled")
            .and_then(Value::as_array)
            .ok_or(Error::SuggestionConflict)?;
        let expected: BTreeMap<_, _> = self
            .decisions
            .iter()
            .map(|decision| (decision.tag.as_str(), decision))
            .collect();
        let mut observed = BTreeSet::new();
        for fill in filled {
            let tag = fill
                .get("tag")
                .and_then(Value::as_str)
                .ok_or(Error::SuggestionConflict)?;
            let source = fill
                .get("provenance")
                .and_then(Value::as_str)
                .ok_or(Error::SuggestionConflict)?;
            let digest = fill
                .get("value_sha256")
                .and_then(Value::as_str)
                .ok_or(Error::SuggestionConflict)?;
            if source == "llm" {
                let decision = expected.get(tag).ok_or(Error::SuggestionConflict)?;
                if decision.source != FinalValueSource::Llm
                    || digest != decision.final_digest.as_str()
                {
                    return Err(Error::SuggestionConflict);
                }
            }
            if let Some(decision) = expected.get(tag) {
                let expected_source = decision.source.as_str();
                if source != expected_source || digest != decision.final_digest.as_str() {
                    return Err(Error::SuggestionConflict);
                }
                observed.insert(tag);
            }
        }
        if observed.len() != expected.len() {
            return Err(Error::SuggestionConflict);
        }
        object.insert(
            "prompt_version".into(),
            Value::String(self.prompt_version.clone()),
        );
        object.insert("job_id".into(), Value::String(self.job.as_str().into()));
        let canonical = CanonicalJson::parse(&report.to_string())?;
        Ok(ValidatedFillAuthorization {
            tenant: self.tenant.clone(),
            job: self.job.clone(),
            attempt: self.attempt,
            lease_token: self.lease_token.clone(),
            request_digest: self.request_digest.clone(),
            report_digest: Digest::of(canonical.as_str().as_bytes()),
        })
    }
}

/// Single-use in-memory proof returned only after child-report validation.
pub struct ValidatedFillAuthorization {
    pub(crate) tenant: TenantId,
    pub(crate) job: JobId,
    pub(crate) attempt: u32,
    pub(crate) lease_token: String,
    pub(crate) request_digest: Digest,
    pub(crate) report_digest: Digest,
}

pub(crate) fn valid_text(value: &str) -> bool {
    value.chars().all(|character| {
        matches!(character, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')
    })
}
