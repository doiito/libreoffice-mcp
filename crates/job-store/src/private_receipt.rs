//! Bounded trusted receipt/evaluation values. Never public job-result payloads.
use crate::Error;
use lomcp_workspace::Digest;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use zeroize::Zeroizing;

pub const PRIVATE_RECEIPT_LIMIT: usize = 262144;
pub const PRIVATE_DECODED_LIMIT: usize = 32768;
pub const PRIVATE_EVALUATION_LIMIT: usize = 131072;

macro_rules! fixed_enum {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, Eq, PartialEq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub(crate) fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }
            pub(crate) fn parse(value: &str) -> Result<Self, Error> {
                match value { $($value => Ok(Self::$variant)),+, _ => Err(Error::Corrupt) }
            }
        }
    };
}
fixed_enum!(AuditReceiptSource { HttpJson => "http_json", Unobserved => "unobserved" });
fixed_enum!(AuditBodyState {
    Missing => "missing", Complete => "complete", Truncated => "truncated", Incomplete => "incomplete"
});
fixed_enum!(AuditMissingReason {
    AdapterUnobserved => "adapter_unobserved", NotSent => "not_sent", NoResponse => "no_response",
    HttpStatus => "http_status", ErrorEnvelope => "error_envelope", ContentType => "content_type",
    DeclaredLength => "declared_length", Interrupted => "interrupted"
});
fixed_enum!(AuditOutcome {
    Success => "success", Configuration => "configuration", Authentication => "authentication",
    RateLimited => "rate_limited", Unavailable => "unavailable", Transport => "transport",
    Timeout => "timeout", Rejected => "rejected", Refusal => "refusal", Truncated => "truncated",
    Protocol => "protocol", OutputLimit => "output_limit", Budget => "budget", Cancelled => "cancelled",
    Interrupted => "interrupted"
});

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PrivateReceiptMetadata {
    pub source: AuditReceiptSource,
    pub status: Option<u16>,
    pub body_state: AuditBodyState,
    pub missing_reason: Option<AuditMissingReason>,
    pub outcome: AuditOutcome,
}

/// Explicit trusted access only; no implicit formatting, cloning or encoding.
/// ```compile_fail
/// fn need<T: std::fmt::Debug>() {} need::<lomcp_job_store::PrivateAuditReceipt>();
/// ```
/// ```compile_fail
/// fn need<T: serde::Serialize>() {} need::<lomcp_job_store::PrivateAuditReceipt>();
/// ```
/// ```compile_fail
/// fn need<T: Clone>() {} need::<lomcp_job_store::PrivateAuditReceipt>();
/// ```
/// ```compile_fail
/// fn need<T: serde::de::DeserializeOwned>() {} need::<lomcp_job_store::PrivateAuditReceipt>();
/// ```
pub struct PrivateAuditReceipt {
    request_digest: Digest,
    metadata: PrivateReceiptMetadata,
    raw: Option<Zeroizing<Vec<u8>>>,
    decoded: Option<Zeroizing<Vec<u8>>>,
}
impl PrivateAuditReceipt {
    pub fn new(
        request_digest: Digest,
        metadata: PrivateReceiptMetadata,
        raw: Option<&[u8]>,
        decoded: Option<&[u8]>,
    ) -> Result<Self, Error> {
        Self::validate(metadata, raw, decoded)?;
        Self::from_owned(
            request_digest,
            metadata,
            raw.map(|value| Zeroizing::new(value.to_vec())),
            decoded.map(|value| Zeroizing::new(value.to_vec())),
        )
    }
    pub(crate) fn from_owned(
        request_digest: Digest,
        metadata: PrivateReceiptMetadata,
        raw: Option<Zeroizing<Vec<u8>>>,
        decoded: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<Self, Error> {
        Self::validate(
            metadata,
            raw.as_deref().map(Vec::as_slice),
            decoded.as_deref().map(Vec::as_slice),
        )?;
        Ok(Self {
            request_digest,
            metadata,
            raw,
            decoded,
        })
    }
    pub(crate) fn validate(
        meta: PrivateReceiptMetadata,
        raw: Option<&[u8]>,
        decoded: Option<&[u8]>,
    ) -> Result<(), Error> {
        let present = meta.body_state != AuditBodyState::Missing;
        if raw.is_some_and(|v| v.len() > PRIVATE_RECEIPT_LIMIT)
            || decoded.is_some_and(|v| v.len() > PRIVATE_DECODED_LIMIT)
            || meta.status.is_some_and(|s| !(100..=599).contains(&s))
            || present != raw.is_some()
            || present == meta.missing_reason.is_some()
            || (meta.source == AuditReceiptSource::Unobserved && (present || meta.status.is_some()))
            || (present
                && (meta.source != AuditReceiptSource::HttpJson || meta.status != Some(200)))
            || (decoded.is_some() && meta.body_state != AuditBodyState::Complete)
            || (meta.outcome == AuditOutcome::Success
                && (meta.body_state != AuditBodyState::Complete || decoded.is_none()))
            || (meta.body_state == AuditBodyState::Complete && raw.is_some_and(recognized_error))
        {
            return Err(Error::Invalid("private receipt"));
        }
        Ok(())
    }
    pub fn request_digest(&self) -> &Digest {
        &self.request_digest
    }
    pub fn metadata(&self) -> PrivateReceiptMetadata {
        self.metadata
    }
    pub fn raw_for_audit(&self) -> Option<&[u8]> {
        self.raw.as_deref().map(Vec::as_slice)
    }
    pub fn decoded_for_audit(&self) -> Option<&[u8]> {
        self.decoded.as_deref().map(Vec::as_slice)
    }
    pub(crate) fn stored_payload_bytes(&self) -> u64 {
        self.raw_for_audit().map_or(0, |v| v.len() as u64)
            + self.decoded_for_audit().map_or(0, |v| v.len() as u64)
    }
}

fn recognized_error(raw: &[u8]) -> bool {
    // Examine every occurrence, including duplicate error keys. Borrow values
    // rather than copying a potentially credential-bearing error envelope.
    struct Classification;
    impl<'de> serde::de::Visitor<'de> for Classification {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("object")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<bool, M::Error> {
            let mut error = false;
            while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
                error |= key == "error" && value.get() != "null";
                if key == "type" {
                    error |= serde_json::from_str::<String>(value.get()).ok().as_deref()
                        == Some("error");
                }
            }
            Ok(error)
        }
    }
    serde::de::Deserializer::deserialize_map(
        &mut serde_json::Deserializer::from_slice(raw),
        Classification,
    )
    .unwrap_or(false)
}

/// A versioned, checksummed evaluation object; this does not authorize adoption.
/// ```compile_fail
/// fn need<T: std::fmt::Debug>() {} need::<lomcp_job_store::PrivateAuditEvaluation>();
/// ```
/// ```compile_fail
/// fn need<T: serde::Serialize>() {} need::<lomcp_job_store::PrivateAuditEvaluation>();
/// ```
/// ```compile_fail
/// fn need<T: Clone>() {} need::<lomcp_job_store::PrivateAuditEvaluation>();
/// ```
/// ```compile_fail
/// fn need<T: serde::de::DeserializeOwned>() {} need::<lomcp_job_store::PrivateAuditEvaluation>();
/// ```
pub struct PrivateAuditEvaluation(Zeroizing<Vec<u8>>);
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluationEnvelope<'a> {
    schema: &'a str,
    sha256: &'a str,
    binding: &'a str,
    #[serde(borrow)]
    data: &'a RawValue,
}
impl PrivateAuditEvaluation {
    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > PRIVATE_EVALUATION_LIMIT {
            return Err(Error::Invalid("private evaluation size"));
        }
        let data: &RawValue =
            serde_json::from_slice(bytes).map_err(|_| Error::Invalid("private evaluation"))?;
        if !data.get().starts_with('{') {
            return Err(Error::Invalid("private evaluation object"));
        }
        let result = Self(Zeroizing::new(data.get().as_bytes().to_vec()));
        // Include the future fixed-size binding/checksum envelope before
        // accepting input; it must fit the existing entire-column reservation.
        result.encoded_for(&Digest::of(b"size probe"))?;
        Ok(result)
    }
    pub(crate) fn from_encoded(bytes: Zeroizing<Vec<u8>>, binding: &Digest) -> Result<Self, Error> {
        if bytes.len() > PRIVATE_EVALUATION_LIMIT {
            return Err(Error::Invalid("private evaluation size"));
        }
        let input: EvaluationEnvelope<'_> =
            serde_json::from_slice(&bytes).map_err(|_| Error::Invalid("private evaluation"))?;
        if input.schema != "suggestion-evaluation/v1"
            || !input.data.get().starts_with('{')
            || input.binding != binding.as_str()
            || Digest::of(input.data.get().as_bytes()).as_str() != input.sha256
        {
            return Err(Error::Invalid("private evaluation checksum"));
        }
        Ok(Self(Zeroizing::new(input.data.get().as_bytes().to_vec())))
    }
    pub fn json_for_audit(&self) -> &[u8] {
        &self.0
    }
    pub(crate) fn encoded_for(&self, binding: &Digest) -> Result<Zeroizing<Vec<u8>>, Error> {
        let data: &RawValue = serde_json::from_slice(&self.0).map_err(|_| Error::Corrupt)?;
        let digest = Digest::of(data.get().as_bytes());
        let encoded = Zeroizing::new(
            serde_json::to_vec(&EvaluationEnvelope {
                schema: "suggestion-evaluation/v1",
                sha256: digest.as_str(),
                binding: binding.as_str(),
                data,
            })
            .map_err(|_| Error::Corrupt)?,
        );
        if encoded.len() > PRIVATE_EVALUATION_LIMIT {
            return Err(Error::Invalid("private evaluation size"));
        }
        Ok(encoded)
    }
}
