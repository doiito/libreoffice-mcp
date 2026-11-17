//! Private audit inputs. No public logging/serialization or implicit authority.
use crate::{
    Error,
    plan::CompletionRequest,
    provider::{Completion, ProviderFailure},
};
use zeroize::Zeroizing;

pub const MAX_RECEIPT_BODY_BYTES: usize = 256 * 1024;
pub const MAX_AUDIT_PROMPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptSource {
    HttpJson,
    Unobserved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptBodyState {
    Missing,
    Complete,
    Truncated,
    Incomplete,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingReceiptReason {
    AdapterUnobserved,
    NotSent,
    NoResponse,
    HttpStatus,
    ErrorEnvelope,
    ContentType,
    DeclaredLength,
    Interrupted,
}

/// Sensitive response bytes require explicit trusted audit access.
///
/// ```compile_fail
/// fn debug<T: std::fmt::Debug>() {}
/// debug::<lomcp_suggest::receipt::PrivateReceipt>();
/// ```
/// ```compile_fail
/// fn serialize<T: serde::Serialize>() {}
/// serialize::<lomcp_suggest::receipt::PrivateReceipt>();
/// ```
pub struct PrivateReceipt {
    request_digest: String,
    source: ReceiptSource,
    pub(crate) status: Option<u16>,
    state: ReceiptBodyState,
    missing: Option<MissingReceiptReason>,
    body: Option<Zeroizing<Vec<u8>>>,
}
impl PrivateReceipt {
    pub(crate) fn missing(
        request: &CompletionRequest,
        source: ReceiptSource,
        reason: MissingReceiptReason,
    ) -> Self {
        Self {
            request_digest: request.identity_digest(),
            source,
            status: None,
            state: ReceiptBodyState::Missing,
            missing: Some(reason),
            body: None,
        }
    }
    pub(crate) fn set_missing(&mut self, reason: MissingReceiptReason) {
        self.state = ReceiptBodyState::Missing;
        self.missing = Some(reason);
        self.body = None;
    }
    pub(crate) fn received(&mut self, body: Zeroizing<Vec<u8>>, state: ReceiptBodyState) {
        debug_assert!(body.len() <= MAX_RECEIPT_BODY_BYTES);
        debug_assert!(state != ReceiptBodyState::Missing);
        self.body = Some(body);
        self.state = state;
        self.missing = None;
    }
    pub fn request_digest(&self) -> &str {
        &self.request_digest
    }
    pub fn source(&self) -> ReceiptSource {
        self.source
    }
    pub fn response_status(&self) -> Option<u16> {
        self.status
    }
    pub fn body_state(&self) -> ReceiptBodyState {
        self.state
    }
    pub fn missing_reason(&self) -> Option<MissingReceiptReason> {
        self.missing
    }
    pub fn raw_body_for_audit(&self) -> Option<&[u8]> {
        self.body.as_deref().map(Vec::as_slice)
    }
    /// Digest of the retained bytes, including only a prefix when incomplete.
    pub fn retained_body_sha256(&self) -> Option<String> {
        self.raw_body_for_audit().map(docx_template::sha256)
    }
}

/// The outcome still owns the original usage/error contract. A complete body
/// grants no cache, generation, retry, refund or adoption permission.
///
/// ```compile_fail
/// fn debug<T: std::fmt::Debug>() {}
/// debug::<lomcp_suggest::receipt::ProviderObservation>();
/// ```
/// ```compile_fail
/// fn serialize<T: serde::Serialize>() {}
/// serialize::<lomcp_suggest::receipt::ProviderObservation>();
/// ```
pub struct ProviderObservation {
    pub result: Result<Completion, ProviderFailure>,
    pub receipt: PrivateReceipt,
}

/// Semantic redacted Prompt, never an authenticated HTTP request.
///
/// ```compile_fail
/// fn debug<T: std::fmt::Debug>() {}
/// debug::<lomcp_suggest::receipt::PrivatePrompt>();
/// ```
/// ```compile_fail
/// fn serialize<T: serde::Serialize>() {}
/// serialize::<lomcp_suggest::receipt::PrivatePrompt>();
/// ```
pub struct PrivatePrompt {
    request_digest: String,
    bytes: Zeroizing<Vec<u8>>,
}
impl PrivatePrompt {
    pub(crate) fn from_request(request: &CompletionRequest) -> Result<Self, Error> {
        let request_digest = request.identity_digest();
        let bytes = Zeroizing::new(
            serde_json::to_vec(&serde_json::json!({
                "schema": "suggestion-audit-prompt/v1", "request_digest": request_digest,
                "prompt_version": request.asset.version, "prompt_sha256": request.asset.sha256,
                "system": request.asset.system, "user": request.user,
                "response_schema": request.schema, "limits": request.limits,
            }))
            .map_err(|_| Error::InvalidInput)?,
        );
        if bytes.len() > MAX_AUDIT_PROMPT_BYTES {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            request_digest,
            bytes,
        })
    }
    pub fn request_digest(&self) -> &str {
        &self.request_digest
    }
    pub fn bytes_for_audit(&self) -> &[u8] {
        &self.bytes
    }
    pub fn sha256(&self) -> String {
        docx_template::sha256(&self.bytes)
    }
}
