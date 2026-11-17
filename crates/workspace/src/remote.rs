//! S3 authority for document bytes. No caller-controlled object keys and no
//! raw SDK errors cross this module (they can contain credentials/URLs).
use crate::{Digest, Error, IoBudget, S3Config, budget::Signal};
use futures_util::StreamExt;
use object_store::{
    GetOptions, GetRange, ObjectStore, PutMode, PutOptions, RetryConfig, UpdateVersion,
    aws::{AmazonS3Builder, S3ConditionalPut},
    client::{
        ClientOptions, HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest,
        HttpResponse, HttpResponseBody, HttpService,
    },
    path::Path as ObjectPath,
};
use serde::Deserialize;
use std::{
    future::Future,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};
use zeroize::Zeroize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    access_key_id: String,
    secret_access_key: String,
    #[serde(default)]
    session_token: Option<String>,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        self.access_key_id.zeroize();
        self.secret_access_key.zeroize();
        self.session_token.zeroize();
    }
}

// Disable ambient proxies and redirects, including same-host redirects. A
// signed request must be sent only to the explicitly configured endpoint.
#[derive(Debug)]
struct Connector(reqwest12::Client);
impl HttpConnector for Connector {
    fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(BoundedClient(self.0.clone())))
    }
}
#[derive(Debug)]
struct BoundedClient(reqwest12::Client);
#[async_trait::async_trait]
impl HttpService for BoundedClient {
    async fn call(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        use http_body_util::BodyExt;
        let data_get = request.method().as_str() == "GET";
        let head = request.method().as_str() == "HEAD";
        let response = self.0.call(request).await?;
        if data_get && response.status().is_success() {
            return Ok(response);
        }
        // The SDK collects XML error bodies internally. Bound them before
        // SDK decoding, as well as bounding successful document streams later.
        const METADATA_LIMIT: usize = 64 * 1024;
        if !head
            && response
                .headers()
                .get("content-length")
                .and_then(|h| h.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .is_some_and(|n| n > METADATA_LIMIT as u64)
        {
            return Err(HttpError::new(HttpErrorKind::Decode, Error::TooLarge));
        }
        let (parts, body) = response.into_parts();
        let body = http_body_util::Limited::new(body, METADATA_LIMIT)
            .map_err(|_| HttpError::new(HttpErrorKind::Decode, Error::TooLarge));
        Ok(HttpResponse::from_parts(parts, HttpResponseBody::new(body)))
    }
}

struct IoRuntime(Option<tokio::runtime::Runtime>);
impl Drop for IoRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}
pub(super) struct Remote {
    store: Arc<dyn ObjectStore>,
    prefix: String,
    runtime: IoRuntime,
    timeout: Duration,
    // Bound active requests before allocating network tasks; callers are
    // already bounded by the native worker and MCP request admission ceilings.
    gate: Arc<Gate>,
    stop: Arc<Signal>,
}
struct Gate {
    active: Mutex<usize>,
    available: Condvar,
}
struct Permit(Arc<Gate>);
impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.0.active.lock() {
            *active -= 1;
            self.0.available.notify_one();
        }
    }
}
impl Remote {
    pub fn new(config: &S3Config, stop: Arc<Signal>) -> Result<Self, Error> {
        let credentials = load_credentials(&config.credentials_file)?;
        let valid = |v: &str| !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control);
        if !valid(&credentials.access_key_id)
            || !valid(&credentials.secret_access_key)
            || credentials
                .session_token
                .as_ref()
                .is_some_and(|v| !valid(v))
        {
            return Err(Error::StorageConfig);
        }
        let timeout = Duration::from_secs(config.timeout_secs);
        let client = reqwest12::Client::builder()
            .https_only(!config.allow_http)
            .redirect(reqwest12::redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(10)))
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()
            .map_err(|_| Error::StorageConfig)?;
        let mut builder = AmazonS3Builder::new()
            .with_endpoint(config.endpoint.trim_end_matches('/'))
            .with_bucket_name(&config.bucket)
            .with_region(&config.region)
            .with_access_key_id(&credentials.access_key_id)
            .with_secret_access_key(&credentials.secret_access_key)
            .with_allow_http(config.allow_http)
            .with_virtual_hosted_style_request(false)
            .with_conditional_put(S3ConditionalPut::ETagMatch)
            .with_http_connector(Connector(client))
            .with_retry(RetryConfig {
                max_retries: 0,
                retry_timeout: timeout,
                ..Default::default()
            });
        if let Some(token) = &credentials.session_token {
            builder = builder.with_token(token);
        }
        let store = builder.build().map_err(|_| Error::StorageConfig)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("lomcp-s3-io")
            .enable_all()
            .build()
            .map_err(Error::Io)?;
        Ok(Self {
            store: Arc::new(store),
            prefix: config.prefix.clone(),
            runtime: IoRuntime(Some(runtime)),
            timeout,
            gate: Arc::new(Gate {
                active: Mutex::new(0),
                available: Condvar::new(),
            }),
            stop,
        })
    }
    fn location(&self, relative: &str) -> ObjectPath {
        // All relative names are constructed here or by typed tenant/IDs.
        ObjectPath::from(format!("{}/{}", self.prefix, relative))
    }
    fn budget(&self, budget: Option<&IoBudget>) -> IoBudget {
        budget.map_or_else(|| IoBudget::new(self.timeout), |b| b.capped(self.timeout))
    }
    fn check(&self, budget: &IoBudget) -> Result<(), Error> {
        budget.check()?;
        if self.stop.is_cancelled() {
            return Err(Error::StorageUnavailable);
        }
        Ok(())
    }
    fn run<T: Send + 'static>(
        &self,
        budget: &IoBudget,
        future: impl Future<Output = Result<T, Error>> + Send + 'static,
    ) -> Result<T, Error> {
        let _admission =
            crate::activity::PhaseScope::enter(crate::activity::IoPhase::RemoteAdmission);
        self.check(budget)?;
        let mut active = self
            .gate
            .active
            .lock()
            .map_err(|_| Error::StorageUnavailable)?;
        while *active >= 16 {
            self.check(budget)?;
            let wait = budget.remaining()?.min(Duration::from_millis(20));
            (active, _) = self
                .gate
                .available
                .wait_timeout(active, wait)
                .map_err(|_| Error::StorageUnavailable)?;
        }
        self.check(budget)?;
        *active += 1;
        let permit = Permit(self.gate.clone());
        drop(active);
        let _waiting = crate::activity::PhaseScope::enter(crate::activity::IoPhase::RemoteWait);
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let task_budget = budget.clone();
        let stop = self.stop.clone();
        let task = self.runtime.0.as_ref().ok_or(Error::StorageUnavailable)?.spawn(async move {
            let _permit = permit;
            let remaining = match task_budget.remaining() {
                Ok(value) => value,
                Err(error) => { let _ = send.send(Err(error)); return; }
            };
            let result = tokio::select! {
                biased;
                _ = stop.cancelled() => Err(Error::StorageUnavailable),
                _ = task_budget.cancelled() => Err(Error::StorageUnavailable),
                result = tokio::time::timeout(remaining, future) => result.unwrap_or(Err(Error::StorageUnavailable)),
            };
            let _ = send.send(result);
        });
        loop {
            if let Err(error) = self.check(budget) {
                task.abort();
                return Err(error);
            }
            // Never block indefinitely if IO runtime scheduling fails. Aborting
            // the task drops its future and its owned admission permit.
            let wait = match budget.remaining() {
                Ok(remaining) => remaining.min(Duration::from_millis(20)),
                Err(error) => {
                    task.abort();
                    return Err(error);
                }
            };
            match receive.recv_timeout(wait) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(Error::StorageUnavailable);
                }
            }
        }
    }
    pub fn claim(
        &self,
        deployment: &str,
        fingerprint: &Digest,
        initializing: bool,
        budget: Option<&IoBudget>,
    ) -> Result<(), Error> {
        let budget = self.budget(budget);
        let bytes =
            serde_json::to_vec(&("lomcp-storage-owner/v1", deployment, fingerprint.as_str()))
                .map_err(|_| Error::StorageIdentity)?;
        let key = self.location(".lomcp-storage/owner.json");
        match self.read_key(key.clone(), 4096, None, &budget)? {
            Some(actual) if actual == bytes => Ok(()),
            Some(_) => Err(Error::StorageIdentity),
            None if initializing => {
                self.create_key(key.clone(), bytes.clone(), &budget)?;
                if self.read_key(key, 4096, None, &budget)? == Some(bytes) {
                    Ok(())
                } else {
                    Err(Error::StorageIdentity)
                }
            }
            None => Err(Error::StorageIdentity),
        }
    }
    /// Single conditional PUT. Any failure is conservatively ambiguous until
    /// a complete bounded read proves these exact bytes were committed.
    fn create_key(&self, key: ObjectPath, bytes: Vec<u8>, budget: &IoBudget) -> Result<(), Error> {
        let store = self.store.clone();
        let put_key = key.clone();
        let expected = Digest::of(&bytes);
        let length = bytes.len();
        let result = self.run(budget, async move {
            store
                .put_opts(
                    &put_key,
                    bytes.into(),
                    PutOptions {
                        mode: PutMode::Create,
                        ..Default::default()
                    },
                )
                .await
                .map(|_| ())
                .map_err(|_| Error::StorageUncertain)
        });
        // Also verify successful PUT, rather than trusting ETag as a digest.
        let actual = self.read_key(key, length, None, budget);
        match actual {
            Ok(Some(data)) if Digest::of(&data) == expected && data.len() == length => Ok(()),
            Ok(Some(_)) => Err(Error::Integrity),
            _ => {
                let _ = result;
                Err(Error::StorageUncertain)
            }
        }
    }
    pub fn put(
        &self,
        relative: &str,
        bytes: &[u8],
        budget: Option<&IoBudget>,
    ) -> Result<(), Error> {
        self.create_key(
            self.location(relative),
            bytes.to_vec(),
            &self.budget(budget),
        )
    }
    /// Same-key permanent fence. Never DELETE after entering this protocol:
    /// a previous conditional marker request may still arrive afterwards.
    pub fn install_fence(
        &self,
        relative: &str,
        marker: &[u8],
        original: &Digest,
        original_size: u64,
        budget: Option<&IoBudget>,
    ) -> Result<(), Error> {
        let budget = self.budget(budget);
        let store = self.store.clone();
        let key = self.location(relative);
        let marker = marker.to_vec();
        let original = original.clone();
        self.run(&budget, async move {
            let marker_digest = Digest::of(&marker);
            let marker_size = marker.len() as u64;
            for attempt in 0..=3 {
                let observed = probe(&store, &key, original_size.max(marker_size)).await?;
                let mode = match observed {
                    Some(object)
                        if object.digest == marker_digest && object.size == marker_size =>
                    {
                        return Ok(());
                    }
                    Some(object) if object.digest == original && object.size == original_size => {
                        if object
                            .version
                            .e_tag
                            .as_ref()
                            .is_none_or(|tag| tag.is_empty() || tag.len() > 512)
                        {
                            return Err(Error::StorageUncertain);
                        }
                        PutMode::Update(object.version)
                    }
                    Some(_) => return Err(Error::Integrity),
                    None => PutMode::Create,
                };
                if attempt == 3 {
                    break;
                }
                // A failed/unknown marker PUT is safe to observe and converge:
                // every marker request writes the same bytes under a condition.
                let _ = store
                    .put_opts(
                        &key,
                        marker.clone().into(),
                        PutOptions {
                            mode,
                            ..Default::default()
                        },
                    )
                    .await;
            }
            Err(Error::StorageUncertain)
        })
        .map_err(|error| match error {
            Error::Integrity | Error::TooLarge => error,
            _ => Error::StorageUncertain,
        })
    }
    pub fn read(
        &self,
        relative: &str,
        max_bytes: usize,
        budget: Option<&IoBudget>,
    ) -> Result<Vec<u8>, Error> {
        self.read_key(
            self.location(relative),
            max_bytes,
            None,
            &self.budget(budget),
        )?
        .ok_or_else(|| Error::Io(std::io::ErrorKind::NotFound.into()))
    }
    pub fn range(
        &self,
        relative: &str,
        total: u64,
        offset: u64,
        length: usize,
        budget: Option<&IoBudget>,
    ) -> Result<Vec<u8>, Error> {
        let end = total.min(offset.checked_add(length as u64).ok_or(Error::TooLarge)?);
        self.read_key(
            self.location(relative),
            length,
            Some((total, offset..end)),
            &self.budget(budget),
        )?
        .ok_or_else(|| Error::Io(std::io::ErrorKind::NotFound.into()))
    }
    fn read_key(
        &self,
        key: ObjectPath,
        max_bytes: usize,
        requested: Option<(u64, std::ops::Range<u64>)>,
        budget: &IoBudget,
    ) -> Result<Option<Vec<u8>>, Error> {
        let store = self.store.clone();
        self.run(budget, async move {
            let options = GetOptions {
                range: requested
                    .as_ref()
                    .map(|(_, range)| GetRange::Bounded(range.clone())),
                ..Default::default()
            };
            let result = match store.get_opts(&key, options).await {
                Ok(v) => v,
                Err(object_store::Error::NotFound { .. }) => return Ok(None),
                Err(_) => return Err(Error::StorageUnavailable),
            };
            let expected_range = requested
                .as_ref()
                .map_or(0..result.meta.size, |(_, r)| r.clone());
            if result.meta.location != key
                || result.range != expected_range
                || requested
                    .as_ref()
                    .is_some_and(|(size, _)| *size != result.meta.size)
                || result.range.end < result.range.start
            {
                return Err(Error::Integrity);
            }
            let expected = result.range.end - result.range.start;
            if expected > max_bytes as u64 {
                return Err(Error::TooLarge);
            }
            let mut stream = result.into_stream();
            let mut bytes = Vec::with_capacity((expected as usize).min(65536));
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| Error::StorageUnavailable)?;
                if chunk.len() > max_bytes.saturating_sub(bytes.len())
                    || chunk.len() as u64 > expected.saturating_sub(bytes.len() as u64)
                {
                    return Err(Error::TooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
            if bytes.len() as u64 != expected {
                return Err(Error::Integrity);
            }
            Ok(Some(bytes))
        })
    }
    /// Caller must hold a confirmed publication or DB deletion outbox. A
    /// missing object after an uncertain PUT is not permission to call this.
    pub fn delete(&self, relative: &str, budget: Option<&IoBudget>) -> Result<(), Error> {
        let budget = self.budget(budget);
        let key = self.location(relative);
        let store = self.store.clone();
        self.run(&budget, async move {
            store
                .delete(&key)
                .await
                .map_err(|_| Error::StorageUnavailable)?;
            match store.head(&key).await {
                Err(object_store::Error::NotFound { .. }) => Ok(()),
                _ => Err(Error::StorageUncertain),
            }
        })
    }
}

struct Observed {
    digest: Digest,
    size: u64,
    version: UpdateVersion,
}
async fn probe(
    store: &Arc<dyn ObjectStore>,
    key: &ObjectPath,
    max_bytes: u64,
) -> Result<Option<Observed>, Error> {
    use sha2::{Digest as _, Sha256};
    let result = match store.get(key).await {
        Ok(result) => result,
        Err(object_store::Error::NotFound { .. }) => return Ok(None),
        Err(_) => return Err(Error::StorageUnavailable),
    };
    let size = result.meta.size;
    if result.meta.location != *key || result.range != (0..size) {
        return Err(Error::Integrity);
    }
    if size > max_bytes {
        return Err(Error::TooLarge);
    }
    let version = UpdateVersion {
        e_tag: result.meta.e_tag.clone(),
        version: result.meta.version.clone(),
    };
    let mut stream = result.into_stream();
    let mut read = 0u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Error::StorageUnavailable)?;
        if chunk.len() as u64 > size.saturating_sub(read) {
            return Err(Error::TooLarge);
        }
        read += chunk.len() as u64;
        hash.update(&chunk);
    }
    if read != size {
        return Err(Error::Integrity);
    }
    Ok(Some(Observed {
        digest: Digest::parse(format!("{:x}", hash.finalize()))?,
        size,
        version,
    }))
}

fn load_credentials(path: &std::path::Path) -> Result<Credentials, Error> {
    let bytes = crate::read_private_file(path, 16 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::StorageConfig)
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    fn remote() -> Arc<Remote> {
        Arc::new(Remote {
            store: Arc::new(object_store::memory::InMemory::new()),
            prefix: "budget-test".into(),
            runtime: IoRuntime(Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .unwrap(),
            )),
            timeout: Duration::from_secs(10),
            gate: Arc::new(Gate {
                active: Mutex::new(0),
                available: Condvar::new(),
            }),
            stop: Arc::new(Signal::default()),
        })
    }
    fn wait(predicate: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !predicate() {
            assert!(Instant::now() < deadline, "IO task did not settle");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    fn cloned_budget_is_cumulative_and_capping_cannot_extend_it() {
        let remote = remote();
        let budget = IoBudget::new(Duration::from_millis(200));
        let started = Instant::now();
        remote
            .run(&budget, async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                Ok(())
            })
            .unwrap();
        let result = remote.run(&remote.budget(Some(&budget)), async {
            tokio::time::sleep(Duration::from_millis(120)).await;
            Ok(())
        });
        assert!(matches!(result, Err(Error::StorageUnavailable)));
        assert!(started.elapsed() < Duration::from_millis(600));
        wait(|| *remote.gate.active.lock().unwrap() == 0);
        assert!(budget.check().is_err());
    }
    #[test]
    fn full_admission_queue_obeys_deadline_and_shutdown_without_extra_dispatch() {
        let remote = remote();
        let mut callers = Vec::new();
        for _ in 0..16 {
            let remote = remote.clone();
            callers.push(std::thread::spawn(move || {
                remote.run(
                    &IoBudget::new(Duration::from_secs(10)),
                    std::future::pending::<Result<(), Error>>(),
                )
            }));
        }
        wait(|| *remote.gate.active.lock().unwrap() == 16);
        let dispatched = Arc::new(AtomicBool::new(false));
        let flag = dispatched.clone();
        let started = Instant::now();
        assert!(
            remote
                .run(&IoBudget::new(Duration::from_millis(80)), async move {
                    flag.store(true, Ordering::Release);
                    Ok(())
                })
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(!dispatched.load(Ordering::Acquire));
        assert_eq!(*remote.gate.active.lock().unwrap(), 16);
        let started = Instant::now();
        remote.stop.cancel();
        for caller in callers {
            assert!(caller.join().unwrap().is_err());
        }
        wait(|| *remote.gate.active.lock().unwrap() == 0);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(
            remote
                .run(&IoBudget::new(Duration::from_secs(10)), async { Ok(()) })
                .is_err()
        );
    }
    #[test]
    fn individual_cancel_drops_inflight_future_and_releases_its_permit() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let remote = remote();
        let budget = IoBudget::new(Duration::from_secs(10));
        let caller_budget = budget.clone();
        let dropped = Arc::new(AtomicBool::new(false));
        let probe = Dropped(dropped.clone());
        let caller_remote = remote.clone();
        let caller = std::thread::spawn(move || {
            caller_remote.run(&caller_budget, async move {
                let _probe = probe;
                std::future::pending::<Result<(), Error>>().await
            })
        });
        wait(|| *remote.gate.active.lock().unwrap() == 1);
        let started = Instant::now();
        budget.cancel();
        assert!(caller.join().unwrap().is_err());
        wait(|| dropped.load(Ordering::Acquire) && *remote.gate.active.lock().unwrap() == 0);
        assert!(started.elapsed() < Duration::from_secs(1));
        // An independent operation can still use the shared remote.
        remote
            .run(&IoBudget::new(Duration::from_secs(1)), async { Ok(()) })
            .unwrap();
    }
}
