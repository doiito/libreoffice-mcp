//! Opaque private input for a durable suggestion-preview job.
use crate::{CanonicalJson, Error};
use lomcp_workspace::Digest;
use serde::Deserialize;
use serde_json::value::RawValue;
use zeroize::Zeroizing;

pub const PRIVATE_PREVIEW_SEMANTIC_LIMIT: usize = 120 * 1024;
pub(crate) const PRIVATE_PREVIEW_BODY_LIMIT: usize = 128 * 1024;
pub(crate) const PRIVATE_PREVIEW_METADATA: u64 = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticRequest<'a> {
    schema: &'a str,
    input: &'a RawValue,
    options: &'a RawValue,
}

fn validate_semantic(bytes: &[u8]) -> Result<CanonicalJson, Error> {
    if bytes.is_empty() || bytes.len() > PRIVATE_PREVIEW_SEMANTIC_LIMIT {
        return Err(Error::Invalid("private suggestion request size"));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| Error::Invalid("private suggestion request"))?;
    let canonical = CanonicalJson::parse(text)?;
    let request: SemanticRequest<'_> = serde_json::from_str(canonical.as_str())
        .map_err(|_| Error::Invalid("private suggestion request"))?;
    if request.schema != "suggestion-preview-request/v1"
        || !request.input.get().starts_with('{')
        || !request.options.get().starts_with('{')
    {
        return Err(Error::Invalid("private suggestion request"));
    }
    Ok(canonical)
}

/// Admission input cannot accidentally be logged, cloned, or serialized.
pub struct PrivateSuggestionRequest {
    bytes: Zeroizing<Vec<u8>>,
    digest: Digest,
}

impl PrivateSuggestionRequest {
    pub fn from_semantic_json(bytes: &[u8]) -> Result<Self, Error> {
        let canonical = validate_semantic(bytes)?;
        let bytes = Zeroizing::new(canonical.as_str().as_bytes().to_vec());
        let digest = Digest::of(bytes.as_slice());
        Ok(Self { bytes, digest })
    }

    pub fn request_digest(&self) -> &Digest {
        &self.digest
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Lease-bound request returned only to the trusted Runtime worker.
pub struct PrivateSuggestionInput {
    bytes: Zeroizing<Vec<u8>>,
    digest: Digest,
}

impl PrivateSuggestionInput {
    pub(crate) fn from_stored(bytes: Zeroizing<Vec<u8>>, digest: Digest) -> Result<Self, Error> {
        let canonical = validate_semantic(&bytes)?;
        if canonical.as_str().as_bytes() != bytes.as_slice()
            || Digest::of(bytes.as_slice()) != digest
        {
            return Err(Error::Corrupt);
        }
        Ok(Self { bytes, digest })
    }

    pub fn semantic_json(&self) -> &[u8] {
        &self.bytes
    }

    pub fn request_digest(&self) -> &Digest {
        &self.digest
    }
}
