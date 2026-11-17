//! Bounded real HTTP protocols; endpoint/authentication remain operator-owned.
use crate::receipt::{
    MissingReceiptReason, PrivateReceipt, ProviderObservation, ReceiptBodyState, ReceiptSource,
};
use crate::{Error, MAX_RESPONSE_BYTES, plan::CompletionRequest};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, future::Future, pin::Pin, sync::Mutex, time::Duration};
use zeroize::Zeroizing;

const ENVELOPE_LIMIT: usize = crate::receipt::MAX_RECEIPT_BODY_BYTES;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    OpenAiChat,
    AnthropicMessages,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    JsonSchema,
    JsonObject,
    PromptJson,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderError {
    #[error("PROVIDER_CONFIGURATION")]
    Configuration,
    #[error("PROVIDER_AUTHENTICATION")]
    Authentication,
    #[error("PROVIDER_RATE_LIMIT")]
    RateLimited,
    #[error("PROVIDER_UNAVAILABLE")]
    Unavailable,
    #[error("PROVIDER_TRANSPORT")]
    Transport,
    #[error("PROVIDER_TIMEOUT")]
    Timeout,
    #[error("PROVIDER_REQUEST_REJECTED")]
    Rejected,
    #[error("PROVIDER_REFUSAL")]
    Refusal,
    #[error("PROVIDER_TRUNCATED")]
    Truncated,
    #[error("PROVIDER_PROTOCOL")]
    Protocol,
    #[error("PROVIDER_OUTPUT_LIMIT")]
    OutputLimit,
    #[error("PROVIDER_BUDGET")]
    Budget,
}
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("{code}")]
pub struct ProviderFailure {
    pub code: ProviderError,
    pub retry_after: Option<Duration>,
    pub stop_retry: bool,
    pub observed_usage: Option<Usage>,
}
impl From<ProviderError> for ProviderFailure {
    fn from(code: ProviderError) -> Self {
        Self {
            code,
            retry_after: None,
            stop_retry: false,
            observed_usage: None,
        }
    }
}
impl ProviderFailure {
    pub fn retryable(self) -> bool {
        self.code.retryable() && !self.stop_retry
    }
}
fn retry_hint(headers: &reqwest::header::HeaderMap) -> (Option<Duration>, bool) {
    let Some(header) = headers.get("retry-after") else {
        return (None, false);
    };
    let Some(value) = header.to_str().ok().filter(|s| s.len() <= 128) else {
        return (None, true);
    };
    let seconds = value.parse::<u64>().ok().or_else(|| {
        chrono::DateTime::parse_from_rfc2822(value)
            .ok()
            .map(|date| {
                u64::try_from(
                    (i128::from(date.timestamp())
                        - i128::from(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs(),
                        ))
                    .max(0),
                )
                .unwrap_or(86401)
            })
    });
    match seconds {
        Some(n) if n <= 86400 => (Some(Duration::from_secs(n)), false),
        _ => (None, true),
    }
}
impl ProviderError {
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::Unavailable | Self::Transport | Self::Timeout
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}
impl Usage {
    pub fn total(self) -> Result<u64, ProviderError> {
        self.input_tokens
            .checked_add(self.output_tokens)
            .filter(|n| *n > 0 && *n <= 10_000_000)
            .ok_or(ProviderError::Protocol)
    }
}
/// Deliberately not Debug/Serialize; raw model content belongs in restricted audit.
pub struct Completion {
    pub(crate) json: String,
    pub usage: Usage,
}
impl Completion {
    pub fn content(&self) -> &str {
        &self.json
    }
}
pub type CompletionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Completion, ProviderFailure>> + Send + 'a>>;
pub type ObservationFuture<'a> = Pin<Box<dyn Future<Output = ProviderObservation> + Send + 'a>>;
pub trait Provider: Send + Sync {
    fn complete<'a>(&'a self, request: &'a CompletionRequest) -> CompletionFuture<'a>;
    /// Audit availability can be checked before paying for a request. Legacy
    /// adapters preserve their outcome but never invent a raw HTTP envelope.
    fn receipt_source(&self) -> ReceiptSource {
        ReceiptSource::Unobserved
    }
    fn complete_observed<'a>(&'a self, request: &'a CompletionRequest) -> ObservationFuture<'a> {
        Box::pin(async move {
            let receipt = PrivateReceipt::missing(
                request,
                ReceiptSource::Unobserved,
                MissingReceiptReason::AdapterUnobserved,
            );
            ProviderObservation {
                result: self.complete(request).await,
                receipt,
            }
        })
    }
    fn protocol_name(&self) -> &'static str;
    /// Unregistered adapters cannot use durable execution.
    fn identity_digest(&self) -> Option<String> {
        None
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiTokenField {
    #[default]
    MaxCompletionTokens,
    MaxTokens,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    pub protocol: Protocol,
    pub endpoint: String,
    pub model: String,
    pub api_key_env: String,
    pub format: Format,
    #[serde(default)]
    pub openai_token_field: OpenAiTokenField,
    pub allow_loopback_http: bool,
    pub timeout_secs: u64,
    /// Anthropic is explicitly pinned; no implicit API-version migration.
    pub anthropic_version: Option<String>,
}
impl HttpConfig {
    fn validated_url(&self) -> Result<url::Url, ProviderError> {
        let url = url::Url::parse(&self.endpoint).map_err(|_| ProviderError::Configuration)?;
        let loopback = match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        let anthropic_version_valid = self.protocol == Protocol::AnthropicMessages
            && self.anthropic_version.as_ref().is_some_and(|version| {
                version.len() == 10
                    && version.bytes().enumerate().all(|(i, c)| {
                        if matches!(i, 4 | 7) {
                            c == b'-'
                        } else {
                            c.is_ascii_digit()
                        }
                    })
            });
        if self.endpoint.len() > 2048
            || url.username() != ""
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(url.scheme() == "https"
                || url.scheme() == "http" && self.allow_loopback_http && loopback)
            || url.host().is_none()
            || url.path() == "/"
            || !(1..=300).contains(&self.timeout_secs)
            || self.model.is_empty()
            || self.model.len() > 128
            || !self
                .model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_/.:".contains(&b))
            || self.api_key_env.is_empty()
            || self.api_key_env.len() > 128
            || !self
                .api_key_env
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || !(self.api_key_env.as_bytes()[0].is_ascii_alphabetic()
                || self.api_key_env.as_bytes()[0] == b'_')
            || self.protocol == Protocol::AnthropicMessages
                && (self.format == Format::JsonObject || !anthropic_version_valid)
            || self.protocol == Protocol::OpenAiChat && self.anthropic_version.is_some()
        {
            return Err(ProviderError::Configuration);
        }
        Ok(url)
    }

    /// Validate only non-secret operator configuration; never reads the key.
    pub fn validate(&self) -> Result<(), ProviderError> {
        self.validated_url().map(drop)
    }
}
pub struct HttpProvider {
    config: HttpConfig,
    client: reqwest::Client,
    headers: reqwest::header::HeaderMap,
}
impl HttpProvider {
    pub fn new(
        config: HttpConfig,
        env: impl FnOnce(&str) -> Option<String>,
    ) -> Result<Self, ProviderError> {
        let url = config.validated_url()?;
        let key = Zeroizing::new(env(&config.api_key_env).ok_or(ProviderError::Configuration)?);
        if key.is_empty() || key.len() > 16384 || key.bytes().any(|b| !b.is_ascii_graphic()) {
            return Err(ProviderError::Configuration);
        }
        let mut headers = reqwest::header::HeaderMap::new();
        let (name, value) = if config.protocol == Protocol::OpenAiChat {
            ("authorization", format!("Bearer {}", key.as_str()))
        } else {
            ("x-api-key", key.as_str().into())
        };
        let value = Zeroizing::new(value);
        let mut header = reqwest::header::HeaderValue::from_str(&value)
            .map_err(|_| ProviderError::Configuration)?;
        header.set_sensitive(true);
        headers.insert(reqwest::header::HeaderName::from_static(name), header);
        if config.protocol == Protocol::AnthropicMessages {
            let version = config
                .anthropic_version
                .as_ref()
                .ok_or(ProviderError::Configuration)?;
            headers.insert(
                "anthropic-version",
                reqwest::header::HeaderValue::from_str(version)
                    .map_err(|_| ProviderError::Configuration)?,
            );
        }
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .https_only(url.scheme() == "https")
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(Duration::from_secs(10.min(config.timeout_secs)))
            .timeout(Duration::from_secs(config.timeout_secs))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .http1_max_headers(32)
            .build()
            .map_err(|_| ProviderError::Configuration)?;
        Ok(Self {
            config,
            client,
            headers,
        })
    }
    async fn send(
        &self,
        request: &CompletionRequest,
        receipt: &mut PrivateReceipt,
    ) -> Result<Completion, ProviderFailure> {
        let mut body = request.body(self.config.protocol, &self.config.model, self.config.format);
        if self.config.protocol == Protocol::OpenAiChat
            && self.config.openai_token_field == OpenAiTokenField::MaxTokens
        {
            let limit = body
                .as_object_mut()
                .ok_or(ProviderError::Protocol)?
                .remove("max_completion_tokens")
                .ok_or(ProviderError::Protocol)?;
            body["max_tokens"] = limit;
        }
        let bytes = serde_json::to_vec(&body).map_err(|_| ProviderError::Protocol)?;
        if bytes.len() as u64 + u64::from(request.output_limit()) + 256
            > u64::from(request.limits.context_budget_tokens)
        {
            return Err(ProviderError::Budget.into());
        }
        receipt.set_missing(MissingReceiptReason::NoResponse);
        let response = self
            .client
            .post(&self.config.endpoint)
            .headers(self.headers.clone())
            .header("content-type", "application/json")
            .body(bytes)
            .send()
            .await
            .map_err(transport)?;
        let status = response.status().as_u16();
        receipt.status = Some(status);
        if status != 200 {
            receipt.set_missing(MissingReceiptReason::HttpStatus);
            let (retry_after, stop_retry) = retry_hint(response.headers());
            return Err(ProviderFailure {
                code: match status {
                    401 | 403 => ProviderError::Authentication,
                    429 => ProviderError::RateLimited,
                    500..=599 => ProviderError::Unavailable,
                    _ => ProviderError::Rejected,
                },
                retry_after,
                observed_usage: None,
                stop_retry: stop_retry || status == 429 && retry_after.is_none(),
            });
        }
        if response
            .content_length()
            .is_some_and(|n| n > ENVELOPE_LIMIT as u64)
        {
            receipt.set_missing(MissingReceiptReason::DeclaredLength);
            return Err(ProviderError::OutputLimit.into());
        }
        if !response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
            })
        {
            receipt.set_missing(MissingReceiptReason::ContentType);
            return Err(ProviderError::Protocol.into());
        }
        let mut stream = response.bytes_stream();
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    receipt.received(body, ReceiptBodyState::Incomplete);
                    return Err(transport(error).into());
                }
            };
            if chunk.len() > ENVELOPE_LIMIT - body.len() {
                let keep = ENVELOPE_LIMIT - body.len();
                body.extend_from_slice(&chunk[..keep]);
                receipt.received(body, ReceiptBodyState::Truncated);
                return Err(ProviderError::OutputLimit.into());
            }
            body.extend_from_slice(&chunk);
        }
        receipt.received(body, ReceiptBodyState::Complete);
        let envelope = crate::strict::value(
            receipt.raw_body_for_audit().expect("received body"),
            ENVELOPE_LIMIT,
        )
        .map_err(|_| ProviderError::Protocol)?;
        let usage = read_usage(self.config.protocol, &envelope);
        // Some compatible endpoints wrap API errors in a 200 response. They
        // can echo credentials just like non-200 error bodies. Keep any valid
        // usage for settlement, but never expose that body as model audit data.
        if envelope.get("error").is_some_and(|value| !value.is_null())
            || envelope.get("type").and_then(Value::as_str) == Some("error")
        {
            receipt.set_missing(MissingReceiptReason::ErrorEnvelope);
            return Err(ProviderFailure {
                code: ProviderError::Protocol,
                retry_after: None,
                stop_retry: true,
                observed_usage: usage.ok(),
            });
        }
        let usage = usage?;
        let completion =
            decode(self.config.protocol, &envelope, usage).map_err(|code| ProviderFailure {
                code,
                retry_after: None,
                stop_retry: true,
                observed_usage: Some(usage),
            })?;
        if completion.usage.total()? > request.reservation_tokens()
            || completion.usage.output_tokens > u64::from(request.output_limit())
        {
            return Err(ProviderFailure {
                code: ProviderError::Budget,
                retry_after: None,
                stop_retry: true,
                observed_usage: Some(completion.usage),
            });
        }
        Ok(completion)
    }
}
fn transport(error: reqwest::Error) -> ProviderError {
    if error.is_timeout() {
        ProviderError::Timeout
    } else {
        ProviderError::Transport
    }
}
impl Provider for HttpProvider {
    fn identity_digest(&self) -> Option<String> {
        Some(docx_template::sha256(
            serde_json::to_vec(&self.config).ok()?.as_slice(),
        ))
    }
    fn complete<'a>(&'a self, request: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async move { self.complete_observed(request).await.result })
    }
    fn receipt_source(&self) -> ReceiptSource {
        ReceiptSource::HttpJson
    }
    fn complete_observed<'a>(&'a self, request: &'a CompletionRequest) -> ObservationFuture<'a> {
        Box::pin(async move {
            let mut receipt = PrivateReceipt::missing(
                request,
                ReceiptSource::HttpJson,
                MissingReceiptReason::NotSent,
            );
            let result = self.send(request, &mut receipt).await;
            ProviderObservation { result, receipt }
        })
    }
    fn protocol_name(&self) -> &'static str {
        match self.config.protocol {
            Protocol::OpenAiChat => "openai_chat",
            Protocol::AnthropicMessages => "anthropic_messages",
        }
    }
}
fn tokens(value: &Value, key: &str) -> Result<u64, ProviderError> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or(ProviderError::Protocol)
}
fn read_usage(protocol: Protocol, value: &Value) -> Result<Usage, ProviderError> {
    let usage = value.get("usage").ok_or(ProviderError::Protocol)?;
    let usage = match protocol {
        Protocol::OpenAiChat => {
            let input_tokens = tokens(usage, "prompt_tokens")?;
            let output_tokens = tokens(usage, "completion_tokens")?;
            if tokens(usage, "total_tokens")?
                != input_tokens
                    .checked_add(output_tokens)
                    .ok_or(ProviderError::Protocol)?
            {
                return Err(ProviderError::Protocol);
            }
            Usage {
                input_tokens,
                output_tokens,
            }
        }
        Protocol::AnthropicMessages => {
            let creation = usage
                .get("cache_creation_input_tokens")
                .map(|_| tokens(usage, "cache_creation_input_tokens"))
                .transpose()?
                .unwrap_or(0);
            let read = usage
                .get("cache_read_input_tokens")
                .map(|_| tokens(usage, "cache_read_input_tokens"))
                .transpose()?
                .unwrap_or(0);
            let input_tokens = tokens(usage, "input_tokens")?
                .checked_add(creation)
                .and_then(|n| n.checked_add(read))
                .ok_or(ProviderError::Protocol)?;
            Usage {
                input_tokens,
                output_tokens: tokens(usage, "output_tokens")?,
            }
        }
    };
    usage.total()?;
    Ok(usage)
}
fn decode(protocol: Protocol, value: &Value, usage: Usage) -> Result<Completion, ProviderError> {
    let content = match protocol {
        Protocol::OpenAiChat => {
            let choices = value
                .get("choices")
                .and_then(Value::as_array)
                .filter(|v| v.len() == 1)
                .ok_or(ProviderError::Protocol)?;
            let choice = &choices[0];
            let message = choice.get("message").ok_or(ProviderError::Protocol)?;
            if message
                .get("refusal")
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
            {
                return Err(ProviderError::Refusal);
            }
            if message
                .get("tool_calls")
                .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                || message.get("function_call").is_some_and(|v| !v.is_null())
            {
                return Err(ProviderError::Protocol);
            }
            match choice.get("finish_reason").and_then(Value::as_str) {
                Some("stop") => (),
                Some("length") => return Err(ProviderError::Truncated),
                Some("content_filter") => return Err(ProviderError::Refusal),
                _ => return Err(ProviderError::Protocol),
            }
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return Err(ProviderError::Protocol);
            }
            message
                .get("content")
                .and_then(Value::as_str)
                .ok_or(ProviderError::Protocol)?
        }
        Protocol::AnthropicMessages => {
            if value.get("type").and_then(Value::as_str) != Some("message")
                || value.get("role").and_then(Value::as_str) != Some("assistant")
            {
                return Err(ProviderError::Protocol);
            }
            if value
                .get("stop_details")
                .and_then(|v| v.get("type"))
                .and_then(Value::as_str)
                == Some("refusal")
            {
                return Err(ProviderError::Refusal);
            }
            match value.get("stop_reason").and_then(Value::as_str) {
                Some("end_turn") => (),
                Some("max_tokens" | "model_context_window_exceeded") => {
                    return Err(ProviderError::Truncated);
                }
                Some("refusal") => return Err(ProviderError::Refusal),
                _ => return Err(ProviderError::Protocol),
            }
            let blocks = value
                .get("content")
                .and_then(Value::as_array)
                .filter(|v| v.len() == 1)
                .ok_or(ProviderError::Protocol)?;
            if blocks[0].get("type").and_then(Value::as_str) != Some("text") {
                return Err(ProviderError::Protocol);
            }
            blocks[0]
                .get("text")
                .and_then(Value::as_str)
                .ok_or(ProviderError::Protocol)?
        }
    };
    if content.is_empty() || content.len() > MAX_RESPONSE_BYTES {
        return Err(ProviderError::OutputLimit);
    }
    Ok(Completion {
        json: content.into(),
        usage,
    })
}

/// Explicit recording/replay adapter for offline evaluation; no network fallback.
pub struct FakeProvider {
    replies: Mutex<VecDeque<Result<(String, Usage), ProviderError>>>,
    calls: std::sync::atomic::AtomicUsize,
    identity: String,
}
impl FakeProvider {
    pub fn new(replies: Vec<Result<(String, Usage), ProviderError>>) -> Result<Self, Error> {
        if replies.len() > 128
            || replies.iter().any(|r| {
                r.as_ref()
                    .is_ok_and(|(s, u)| s.len() > MAX_RESPONSE_BYTES || u.total().is_err())
            })
        {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            identity: docx_template::sha256(
                &serde_json::to_vec(&replies).map_err(|_| Error::InvalidInput)?,
            ),
            replies: Mutex::new(replies.into()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    pub fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::Acquire)
    }
}
impl Provider for FakeProvider {
    fn identity_digest(&self) -> Option<String> {
        Some(self.identity.clone())
    }
    fn complete<'a>(&'a self, request: &'a CompletionRequest) -> CompletionFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let (json, usage) = self
                .replies
                .lock()
                .map_err(|_| ProviderError::Protocol)?
                .pop_front()
                .ok_or(ProviderError::Protocol)??;
            if usage.total()? > request.reservation_tokens()
                || usage.output_tokens > u64::from(request.output_limit())
            {
                return Err(ProviderFailure {
                    code: ProviderError::Budget,
                    retry_after: None,
                    stop_retry: true,
                    observed_usage: Some(usage),
                });
            }
            Ok(Completion { json, usage })
        })
    }
    fn protocol_name(&self) -> &'static str {
        "fake_replay"
    }
}
