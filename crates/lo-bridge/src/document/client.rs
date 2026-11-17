use super::{
    BROKER_HEADER, Binding, CHUNK_LIMIT, CONTENT_TYPE, Capabilities, Error, File, JSON_LIMIT,
    JobId, Key, Policy, Request, Scope, Status, Submitted, TENANT_HEADER, credentials::Credentials,
    model,
};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use lomcp_workspace::Digest;
use reqwest::{
    Method, Response, StatusCode, Url,
    header::{self, HeaderMap, HeaderValue},
};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Semaphore;

#[derive(Clone, Copy)]
pub struct Timeouts {
    pub control: Duration,
    pub upload: Duration,
    pub connect: Duration,
}
impl Default for Timeouts {
    fn default() -> Self {
        Self {
            control: Duration::from_secs(10),
            upload: Duration::from_secs(120),
            connect: Duration::from_secs(5),
        }
    }
}
impl Timeouts {
    fn validate(self) -> Result<Self, Error> {
        if self.control.is_zero()
            || self.control > Duration::from_secs(60)
            || self.upload.is_zero()
            || self.upload > Duration::from_secs(600)
            || self.connect.is_zero()
            || self.connect > self.control
        {
            return Err(Error::Config);
        }
        Ok(self)
    }
}

// No Debug implementation: neither endpoint nor authorization is diagnostic.
#[derive(Clone)]
pub struct Client {
    client: reqwest::Client,
    endpoint: Url,
    authorization: HeaderValue,
    timeouts: Timeouts,
    controls: Arc<Semaphore>,
    transfers: Arc<Semaphore>,
    scope: Option<Scope>,
}
pub struct Discovery {
    pub policy: Policy,
    pub capabilities: Capabilities,
}
pub struct Upload {
    pub path: String,
    pub data: Bytes,
}
impl Upload {
    pub fn metadata(&self) -> File {
        File {
            path: self.path.clone(),
            size_bytes: self.data.len() as u64,
            sha256: Digest::of(&self.data),
        }
    }
}
impl Client {
    pub fn from_config(config: &lomcp_config::Sandbox, timeouts: Timeouts) -> Result<Self, Error> {
        let timeouts = timeouts.validate()?;
        let credentials = Credentials::load(config)?;
        let endpoint = Url::parse(config.endpoint.as_deref().ok_or(Error::Config)?)
            .map_err(|_| Error::Config)?;
        if endpoint.scheme() != "https"
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || endpoint.path() != "/"
        {
            return Err(Error::Config);
        }
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(credentials.tls)
            .https_only(true)
            .http1_only()
            .http1_max_headers(32)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(timeouts.connect)
            .timeout(timeouts.control)
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| Error::Config)?;
        Ok(Self {
            client,
            endpoint,
            authorization: credentials.authorization,
            timeouts,
            controls: Arc::new(Semaphore::new(16)),
            transfers: Arc::new(Semaphore::new(16)),
            scope: None,
        })
    }
    /// Pin a discovered or durably saved origin. An unresolved job must never
    /// be rebound to a newly discovered backend or authenticated tenant.
    pub fn with_scope(&self, scope: Scope) -> Self {
        let mut client = self.clone();
        client.scope = Some(scope);
        client
    }
    fn require_scope(&self) -> Result<&Scope, Error> {
        self.scope.as_ref().ok_or(Error::Unpinned)
    }
    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder, Error> {
        let url = self
            .endpoint
            .join(path)
            .map_err(|_| Error::InvalidRequest)?;
        if url.origin() != self.endpoint.origin() {
            return Err(Error::InvalidRequest);
        }
        let mut request = self
            .client
            .request(method, url)
            .header(header::AUTHORIZATION, self.authorization.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        if path.starts_with("/v1/document-") {
            if let Some(scope) = &self.scope {
                request = request
                    .header(BROKER_HEADER, scope.broker_id.as_str())
                    .header(TENANT_HEADER, scope.tenant_scope.as_str());
            } else if path != "/v1/document-policy" {
                return Err(Error::Unpinned);
            }
        }
        Ok(request)
    }
    async fn control<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        key: Option<&Key>,
    ) -> Result<T, Error> {
        let _permit = self
            .controls
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        let mut request = self.request(method, path)?;
        if let Some(key) = key {
            #[derive(serde::Serialize)]
            struct KeyBody<'a> {
                idempotency_key: &'a Key,
            }
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(
                    serde_json::to_vec(&KeyBody {
                        idempotency_key: key,
                    })
                    .map_err(|_| Error::InvalidRequest)?,
                );
        }
        let response = request.send().await.map_err(|_| Error::Transport)?;
        json_response(response, &[StatusCode::OK]).await
    }
    /// Authenticated discovery of the document transport, not a LO readiness
    /// probe. The provider must additionally verify its signed guest wrapper.
    pub async fn discover(&self, entrypoint: &str) -> Result<Discovery, Error> {
        let policy = self.policy().await?;
        let capabilities: Capabilities =
            self.control(Method::GET, "/v1/capabilities", None).await?;
        capabilities.validate_documents(entrypoint)?;
        if policy.max_concurrent > capabilities.limits.max_concurrent {
            return Err(Error::Protocol);
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Ready {
            status: String,
        }
        let _permit = self
            .controls
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        let response = self
            .request(Method::GET, "/readyz")?
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        if response.status() == StatusCode::SERVICE_UNAVAILABLE {
            let _: Vec<u8> = bounded(response, 4096).await?;
            return Err(Error::Unavailable);
        }
        let ready: Ready = json_response(response, &[StatusCode::OK]).await?;
        if ready.status != "ready" {
            return Err(Error::Unavailable);
        }
        Ok(Discovery {
            policy,
            capabilities,
        })
    }
    /// Policy lookup alone never enables office execution.
    pub async fn policy(&self) -> Result<Policy, Error> {
        let policy: Policy = self
            .control(Method::GET, "/v1/document-policy", None)
            .await?;
        policy.validate()?;
        if let Some(scope) = &self.scope {
            if policy.broker_id != scope.broker_id {
                return Err(Error::BrokerMismatch);
            }
            if policy.tenant_scope != scope.tenant_scope {
                return Err(Error::ScopeMismatch);
            }
        }
        Ok(policy)
    }
    /// The caller must durably record the key and request before this method.
    /// Any error or dropped future leaves remote execution unresolved.
    pub async fn submit(
        &self,
        request: &Request,
        uploads: Vec<Upload>,
    ) -> Result<Submitted, Error> {
        let scope = self.require_scope()?;
        if request.broker_id != scope.broker_id {
            return Err(Error::BrokerMismatch);
        }
        if request.tenant_scope != scope.tenant_scope {
            return Err(Error::ScopeMismatch);
        }
        let _permit = self
            .transfers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        request.validate()?;
        if uploads.len() != request.inputs.len()
            || uploads
                .iter()
                .zip(&request.inputs)
                .any(|(input, expected)| {
                    input.path != expected.path
                        || input.data.len() as u64 != expected.size_bytes
                        || Digest::of(&input.data) != expected.sha256
                })
        {
            return Err(Error::InvalidRequest);
        }
        let binding = Binding::from_request(request)?;
        let mut header = model::go_json(request)?.into_bytes();
        header.push(b'\n');
        if header.len() > 64 << 10 {
            return Err(Error::InvalidRequest);
        }
        let size = header.len() as u64 + request.inputs.iter().map(|f| f.size_bytes).sum::<u64>();
        // Bytes slices share the caller's bounded buffers. The HTTP body yields
        // at most 64 KiB per poll and never copies/encodes the full document.
        let chunks = UploadChunks {
            header: Some(Bytes::from(header)),
            files: uploads.into_iter(),
            current: Bytes::new(),
        };
        let body = reqwest::Body::wrap_stream(stream::iter(chunks.map(Ok::<_, std::io::Error>)));
        let response = self
            .request(Method::POST, "/v1/document-jobs")?
            .timeout(self.timeouts.upload)
            .header(header::CONTENT_TYPE, CONTENT_TYPE)
            .header(header::CONTENT_LENGTH, size)
            .body(body)
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        let code = response.status();
        let submitted: Submitted =
            json_response(response, &[StatusCode::OK, StatusCode::ACCEPTED]).await?;
        if submitted.reused != (code == StatusCode::OK) {
            return Err(Error::Protocol);
        }
        submitted.status.validate_binding(&binding)?;
        if submitted.status.state == model::State::Succeeded {
            submitted.status.validate_outputs(&request.outputs)?;
        }
        Ok(submitted)
    }
    pub async fn lookup(&self, key: &Key) -> Result<Status, Error> {
        let status: Status = self
            .control(Method::POST, "/v1/document-jobs/lookup", Some(key))
            .await?;
        status.validate_scope(self.require_scope()?)?;
        if status.idempotency_sha256 != Digest::of(key.as_str().as_bytes()) {
            return Err(Error::Protocol);
        }
        Ok(status)
    }
    pub async fn cancel_key(&self, key: &Key) -> Result<Status, Error> {
        let status: Status = self
            .control(Method::POST, "/v1/document-jobs/cancel", Some(key))
            .await?;
        status.validate_scope(self.require_scope()?)?;
        if status.idempotency_sha256 != Digest::of(key.as_str().as_bytes()) {
            return Err(Error::Protocol);
        }
        if !status.cancel_requested && !status.cleanup_proven() {
            return Err(Error::Protocol);
        }
        Ok(status)
    }
    pub async fn status(&self, id: &JobId) -> Result<Status, Error> {
        self.by_id(id, false).await
    }
    pub async fn cancel(&self, id: &JobId) -> Result<Status, Error> {
        self.by_id(id, true).await
    }
    async fn by_id(&self, id: &JobId, cancel: bool) -> Result<Status, Error> {
        let path = format!(
            "/v1/document-jobs/{}{}",
            id.as_str(),
            if cancel { "/cancel" } else { "" }
        );
        let status: Status = self
            .control(if cancel { Method::POST } else { Method::GET }, &path, None)
            .await?;
        status.validate_scope(self.require_scope()?)?;
        if status.id != *id || cancel && !status.cancel_requested && !status.cleanup_proven() {
            return Err(Error::Protocol);
        }
        Ok(status)
    }
    pub async fn chunk(
        &self,
        status: &Status,
        index: usize,
        offset: u64,
        length: u64,
    ) -> Result<Bytes, Error> {
        let _permit = self
            .transfers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        status.validate_scope(self.require_scope()?)?;
        if status.state != model::State::Succeeded {
            return Err(Error::InvalidRequest);
        }
        let file = status.files.get(index).ok_or(Error::InvalidRequest)?;
        if length == 0
            || length > CHUNK_LIMIT
            || offset > file.size_bytes
            || length > file.size_bytes - offset
        {
            return Err(Error::InvalidRequest);
        }
        let path = format!(
            "/v1/document-jobs/{}/artifacts/{index}?offset={offset}&length={length}",
            status.id.as_str()
        );
        let response = self
            .request(Method::GET, &path)?
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        let response = success(response, &[StatusCode::OK]).await?;
        let headers = response.headers();
        if header_value(headers, header::CONTENT_TYPE.as_str())? != "application/octet-stream"
            || header_value(headers, BROKER_HEADER)? != status.broker_id.as_str()
            || header_value(headers, TENANT_HEADER)? != status.tenant_scope.as_str()
            || header_value(headers, "x-document-job-id")? != status.id.as_str()
            || header_value(headers, "x-artifact-sha256")? != file.sha256.as_str()
            || header_value(headers, "x-artifact-size")? != file.size_bytes.to_string()
            || header_value(headers, "x-artifact-offset")? != offset.to_string()
            || header_value(headers, header::CONTENT_LENGTH.as_str())? != length.to_string()
            || header_value(headers, header::CONTENT_DISPOSITION.as_str())?
                != format!("attachment; filename=\"{}\"", file.path)
        {
            return Err(Error::Protocol);
        }
        let digest = Digest::parse(header_value(headers, "x-chunk-sha256")?.to_owned())
            .map_err(|_| Error::Protocol)?;
        let body = bounded(response, length as usize).await?;
        if body.len() as u64 != length || Digest::of(&body) != digest {
            return Err(Error::Protocol);
        }
        Ok(Bytes::from(body))
    }
    /// Writes only verified chunks. A later error can leave a partial output;
    /// callers must use an unpublished private staging file and remove it.
    pub async fn download(
        &self,
        status: &Status,
        index: usize,
        output: &mut (impl AsyncWrite + Unpin + Send),
    ) -> Result<(), Error> {
        status.validate_scope(self.require_scope()?)?;
        let file = status.files.get(index).ok_or(Error::InvalidRequest)?;
        let mut offset = 0;
        let mut hash = Sha256::new();
        while offset < file.size_bytes {
            let chunk = self
                .chunk(
                    status,
                    index,
                    offset,
                    CHUNK_LIMIT.min(file.size_bytes - offset),
                )
                .await?;
            hash.update(&chunk);
            output.write_all(&chunk).await.map_err(|_| Error::Output)?;
            offset += chunk.len() as u64;
        }
        if format!("{:x}", hash.finalize()) != file.sha256.as_str() {
            return Err(Error::Protocol);
        }
        Ok(())
    }
}
struct UploadChunks {
    header: Option<Bytes>,
    files: std::vec::IntoIter<Upload>,
    current: Bytes,
}
impl Iterator for UploadChunks {
    type Item = Bytes;
    fn next(&mut self) -> Option<Bytes> {
        if let Some(header) = self.header.take() {
            return Some(header);
        }
        if self.current.is_empty() {
            self.current = self.files.next()?.data;
        }
        Some(self.current.split_to(self.current.len().min(64 << 10)))
    }
}
fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Error> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or(Error::Protocol)?;
    if values.next().is_some() {
        return Err(Error::Protocol);
    }
    value.to_str().map_err(|_| Error::Protocol)
}
async fn bounded(response: Response, limit: usize) -> Result<Vec<u8>, Error> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
        || response.headers().contains_key(header::CONTENT_ENCODING)
    {
        return Err(Error::Protocol);
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(part) = stream.next().await {
        let part = part.map_err(|_| Error::Transport)?;
        if part.len() > limit - body.len() {
            return Err(Error::Protocol);
        }
        body.extend_from_slice(&part);
    }
    Ok(body)
}
async fn success(response: Response, allowed: &[StatusCode]) -> Result<Response, Error> {
    let code = response.status();
    if allowed.contains(&code) {
        return Ok(response);
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Failure {
        code: String,
    }
    let body = bounded(response, 4096).await?;
    let failure: Failure = serde_json::from_slice(&body).map_err(|_| Error::Protocol)?;
    Err(match (code, failure.code.as_str()) {
        (StatusCode::BAD_REQUEST, "INVALID_REQUEST") => Error::InvalidRequest,
        (StatusCode::UNAUTHORIZED, "UNAUTHORIZED") => Error::Unauthorized,
        (StatusCode::NOT_FOUND, "NOT_FOUND") => Error::NotFound,
        (StatusCode::CONFLICT, "IDEMPOTENCY_CONFLICT") => Error::Conflict,
        (StatusCode::CONFLICT, "RUNTIME_MISMATCH") => Error::RuntimeMismatch,
        (StatusCode::CONFLICT, "BROKER_MISMATCH") => Error::BrokerMismatch,
        (StatusCode::CONFLICT, "SCOPE_MISMATCH") => Error::ScopeMismatch,
        (StatusCode::CONFLICT, "SUBMISSION_CANCELLED") => Error::SubmissionCancelled,
        (StatusCode::TOO_MANY_REQUESTS, "BUSY") => Error::Busy,
        (StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE") => Error::Unavailable,
        _ => Error::Protocol,
    })
}
async fn json_response<T: DeserializeOwned>(
    response: Response,
    allowed: &[StatusCode],
) -> Result<T, Error> {
    let response = success(response, allowed).await?;
    let content_type = header_value(response.headers(), header::CONTENT_TYPE.as_str())?;
    if content_type != "application/json" && content_type != "application/json; charset=utf-8" {
        return Err(Error::Protocol);
    }
    serde_json::from_slice(&bounded(response, JSON_LIMIT).await?).map_err(|_| Error::Protocol)
}
