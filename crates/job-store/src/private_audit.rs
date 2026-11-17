//! Trusted private audit inputs, separate from public job results/resources.
use crate::Error;
use lomcp_workspace::Digest;
use serde::Deserialize;
use serde_json::value::RawValue;
use zeroize::Zeroizing;

pub const PRIVATE_PROMPT_LIMIT: usize = 65536;
pub const PRIVATE_OUTPUT_RESERVATION: u64 = 262144 + 32768 + 131072 + 4096;
pub(crate) const BLOB_METADATA: u64 = 4096;
pub(crate) const SESSION_METADATA: u64 = 512;
pub(crate) const CLAIM_METADATA: u64 = 512;

#[derive(Clone, Copy, Debug)]
pub struct PrivateAuditPolicy {
    pub retention_days: u16,
    pub global_bytes: u64,
    pub tenant_bytes: u64,
    pub job_bytes: u64,
    pub global_rows: u32,
    pub tenant_rows: u32,
}
impl Default for PrivateAuditPolicy {
    fn default() -> Self {
        Self {
            retention_days: 90,
            global_bytes: 128 * 1024 * 1024,
            tenant_bytes: 32 * 1024 * 1024,
            job_bytes: 16 * 1024 * 1024,
            global_rows: 8192,
            tenant_rows: 2048,
        }
    }
}
impl PrivateAuditPolicy {
    pub fn validate(self) -> Result<(), Error> {
        if !(1..=3650).contains(&self.retention_days)
            || !(1..=256 * 1024 * 1024).contains(&self.global_bytes)
            || !(1..=self.global_bytes).contains(&self.tenant_bytes)
            || !(1..=self.tenant_bytes).contains(&self.job_bytes)
            || !(1..=50000).contains(&self.global_rows)
            || !(1..=self.global_rows).contains(&self.tenant_rows)
        {
            return Err(Error::Invalid("private audit policy"));
        }
        Ok(())
    }
}

/// Versioned semantic Prompt; never an authenticated HTTP request.
/// ```compile_fail
/// fn need<T: std::fmt::Debug>() {} need::<lomcp_job_store::PrivateAuditPrompt>();
/// ```
/// ```compile_fail
/// fn need<T: serde::Serialize>() {} need::<lomcp_job_store::PrivateAuditPrompt>();
/// ```
/// ```compile_fail
/// fn need<T: Clone>() {} need::<lomcp_job_store::PrivateAuditPrompt>();
/// ```
/// ```compile_fail
/// fn need<T: serde::de::DeserializeOwned>() {} need::<lomcp_job_store::PrivateAuditPrompt>();
/// ```
pub struct PrivateAuditPrompt {
    bytes: Zeroizing<Vec<u8>>,
    request_digest: Digest,
    digest: Digest,
    prompt_version: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticPrompt<'a> {
    schema: &'a str,
    request_digest: &'a str,
    prompt_version: &'a str,
    prompt_sha256: &'a str,
    system: &'a RawValue,
    user: &'a RawValue,
    response_schema: &'a RawValue,
    limits: &'a RawValue,
}
impl PrivateAuditPrompt {
    pub fn from_semantic_json(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > PRIVATE_PROMPT_LIMIT {
            return Err(Error::Invalid("private Prompt size"));
        }
        Self::from_owned(Zeroizing::new(bytes.to_vec()))
    }
    pub(crate) fn from_owned(bytes: Zeroizing<Vec<u8>>) -> Result<Self, Error> {
        if bytes.len() > PRIVATE_PROMPT_LIMIT {
            return Err(Error::Invalid("private Prompt size"));
        }
        let input: SemanticPrompt<'_> =
            serde_json::from_slice(&bytes).map_err(|_| Error::Invalid("private Prompt"))?;
        if input.schema != "suggestion-audit-prompt/v1"
            || input.prompt_version.is_empty()
            || input.prompt_version.len() > 64
            || !input.prompt_version.is_ascii()
            || !input.system.get().starts_with('"')
            || !input.user.get().starts_with('"')
            || !input.response_schema.get().starts_with('{')
            || !input.limits.get().starts_with('{')
        {
            return Err(Error::Invalid("private Prompt"));
        }
        Digest::parse(input.prompt_sha256)?;
        let request_digest = Digest::parse(input.request_digest)?;
        let digest = Digest::of(&bytes);
        let prompt_version = input.prompt_version.to_owned();
        Ok(Self {
            bytes,
            request_digest,
            digest,
            prompt_version,
        })
    }
    pub fn request_digest(&self) -> &Digest {
        &self.request_digest
    }
    pub fn sha256(&self) -> &Digest {
        &self.digest
    }
    pub fn prompt_version(&self) -> &str {
        &self.prompt_version
    }
    pub fn bytes_for_audit(&self) -> &[u8] {
        &self.bytes
    }
}
