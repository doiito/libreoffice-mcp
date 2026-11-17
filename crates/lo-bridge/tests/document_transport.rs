#![cfg(unix)]
#![recursion_limit = "256"]
//! Real TLS/HTTP boundary tests. The server is an explicit protocol fixture,
//! never a substitute for the separate Go broker or Firecracker/LO acceptance.
use bytes::Bytes;
use lo_bridge::document::*;
use lomcp_config::Sandbox;
use lomcp_workspace::Digest;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

const ID: &str = "0123456789abcdef01234567";
fn scope() -> Scope {
    Scope {
        broker_id: Digest::of(b"broker"),
        tenant_scope: Digest::of(b"tenant"),
    }
}
fn hash() -> Digest {
    Digest::of(b"runtime")
}
fn assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls")
}
fn request(data: &[u8]) -> Request {
    Request {
        protocol: PROTOCOL.into(),
        broker_id: scope().broker_id,
        tenant_scope: scope().tenant_scope,
        idempotency_key: Key::parse("stable-key").unwrap(),
        runtime_revision: hash(),
        run: Run {
            entrypoint: "/usr/local/bin/lomcp-office".into(),
            backend: "firecracker-linux".into(),
            artifact_manifest_sha256: Digest::of(b"manifest"),
            args: vec!["convert".into()],
            environment: Default::default(),
            cwd: String::new(),
            stdin: None,
            memory_mib: 512,
            vcpus: 1,
            timeout_ms: 1000,
            network: "none".into(),
        },
        inputs: vec![File {
            path: "input.docx".into(),
            size_bytes: data.len() as u64,
            sha256: Digest::of(data),
        }],
        outputs: vec![Output {
            path: "output.pdf".into(),
            max_bytes: 2 << 20,
        }],
    }
}
fn status(request: &Request, state: &str, data: &[u8]) -> Value {
    let terminal = matches!(state, "succeeded" | "failed" | "cancelled");
    let mut value = json!({"idempotency_sha256":Digest::of(request.idempotency_key.as_str().as_bytes()),"broker_id":scope().broker_id,"tenant_scope":scope().tenant_scope,"id":ID,"state":state,"request_sha256":request.request_digest().unwrap(),"runtime_revision":hash(),
        "created_at":"2026-10-29T12:00:00Z","cleanup_confirmed":terminal,"cancel_requested":state=="cancelled","duration_ms":1});
    if terminal {
        value["completed_at"] = "2026-10-29T12:00:01Z".into();
    }
    if state == "succeeded" {
        value["files"] =
            json!([{"path":"output.pdf","size_bytes":data.len(),"sha256":Digest::of(data)}]);
    }
    value
}
struct Raw {
    method: String,
    path: String,
    authorization: String,
    broker_id: String,
    tenant_scope: String,
    size: u64,
    data_sha256: String,
    document_header: Vec<u8>,
}
struct Reply {
    code: u16,
    content_type: &'static str,
    headers: Vec<(String, String)>,
    data: Vec<u8>,
    disconnect: bool,
    delay: Duration,
}
impl Reply {
    fn json(value: Value) -> Self {
        Self {
            code: 200,
            content_type: "application/json",
            headers: vec![],
            data: serde_json::to_vec(&value).unwrap(),
            disconnect: false,
            delay: Duration::ZERO,
        }
    }
    fn raw(code: u16, data: &[u8]) -> Self {
        Self {
            code,
            content_type: "application/json",
            headers: vec![],
            data: data.to_vec(),
            disconnect: false,
            delay: Duration::ZERO,
        }
    }
}
struct Fixture {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    errors: Arc<Mutex<Vec<String>>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Fixture {
    fn new(handler: impl Fn(Raw) -> Reply + Send + 'static) -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(
                CertificateDer::from_pem_slice(&fs::read(assets().join("ca.pem")).unwrap())
                    .unwrap(),
            )
            .unwrap();
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(rustls::crypto::ring::default_provider()),
        )
        .build()
        .unwrap();
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![
                CertificateDer::from_pem_slice(&fs::read(assets().join("server.pem")).unwrap())
                    .unwrap(),
            ],
            PrivateKeyDer::from_pem_slice(&fs::read(assets().join("server-key.pem")).unwrap())
                .unwrap(),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let ended = stop.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let errors = Arc::new(Mutex::new(Vec::new()));
        let faults = errors.clone();
        let thread = thread::spawn(move || {
            for socket in listener.incoming() {
                if ended.load(Ordering::Acquire) {
                    break;
                }
                let socket = socket.unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let connection = rustls::ServerConnection::new(Arc::new(tls.clone())).unwrap();
                let stream = rustls::StreamOwned::new(connection, socket);
                let mut reader = BufReader::new(stream);
                let incoming = (|| -> std::io::Result<Raw> {
                    let mut line = String::new();
                    reader.read_line(&mut line)?;
                    let mut first = line.split_whitespace();
                    let method = first.next().unwrap_or("").to_owned();
                    let path = first.next().unwrap_or("").to_owned();
                    let mut authorization = String::new();
                    let mut broker_id = String::new();
                    let mut tenant_scope = String::new();
                    let mut size = 0;
                    let mut document = false;
                    let mut total = 0;
                    loop {
                        line.clear();
                        reader.read_line(&mut line)?;
                        total += line.len();
                        if total > 64 << 10 {
                            return Err(std::io::Error::other("fixture header limit"));
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if line.is_empty() {
                            return Err(std::io::Error::other("fixture short headers"));
                        }
                        let (name, value) = line
                            .split_once(':')
                            .ok_or_else(|| std::io::Error::other("fixture header"))?;
                        match name.to_ascii_lowercase().as_str() {
                            "content-length" => {
                                size = value.trim().parse().map_err(std::io::Error::other)?
                            }
                            "authorization" => authorization = value.trim().to_owned(),
                            "x-document-broker-id" => broker_id = value.trim().to_owned(),
                            "x-document-tenant-scope" => tenant_scope = value.trim().to_owned(),
                            "content-type" => document = value.trim() == CONTENT_TYPE,
                            _ => (),
                        }
                    }
                    if size > INPUT_TOTAL_LIMIT + JSON_LIMIT as u64 {
                        return Err(std::io::Error::other("fixture body budget"));
                    }
                    let mut document_header = Vec::new();
                    let mut remaining = size;
                    if document {
                        reader
                            .by_ref()
                            .take(JSON_LIMIT as u64)
                            .read_until(b'\n', &mut document_header)?;
                        remaining = remaining
                            .checked_sub(document_header.len() as u64)
                            .ok_or_else(|| std::io::Error::other("fixture short body"))?;
                    }
                    let mut hash = Sha256::new();
                    let mut block = [0; 64 << 10];
                    while remaining > 0 {
                        let take = (remaining as usize).min(block.len());
                        reader.read_exact(&mut block[..take])?;
                        hash.update(&block[..take]);
                        remaining -= take as u64;
                    }
                    Ok(Raw {
                        method,
                        path,
                        authorization,
                        broker_id,
                        tenant_scope,
                        size,
                        data_sha256: format!("{:x}", hash.finalize()),
                        document_header,
                    })
                })();
                let incoming = match incoming {
                    Ok(value) => value,
                    Err(error) => {
                        faults.lock().unwrap().push(error.to_string());
                        continue;
                    }
                };
                counter.fetch_add(1, Ordering::AcqRel);
                let reply = handler(incoming);
                thread::sleep(reply.delay);
                if reply.disconnect {
                    continue;
                }
                let mut stream = reader.into_inner();
                let result = (|| -> std::io::Result<()> {
                    write!(
                        stream,
                        "HTTP/1.1 {} Fixture\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        reply.code,
                        reply.content_type,
                        reply.data.len()
                    )?;
                    for (name, value) in reply.headers {
                        write!(stream, "{name}: {value}\r\n")?;
                    }
                    stream.write_all(b"\r\n")?;
                    stream.write_all(&reply.data)?;
                    stream.flush()
                })();
                if let Err(error) = result {
                    faults.lock().unwrap().push(error.to_string());
                }
            }
        });
        Self {
            address,
            stop,
            calls,
            errors,
            thread: Some(thread),
        }
    }
    fn credentials(&self, base: &Path) -> Sandbox {
        for (source, name) in [
            ("ca.pem", "ca.pem"),
            ("client.pem", "client.pem"),
            ("client-key.pem", "key.pem"),
        ] {
            fs::copy(assets().join(source), base.join(name)).unwrap();
            fs::set_permissions(base.join(name), fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(base.join("token"), b"test-token\n").unwrap();
        fs::set_permissions(base.join("token"), fs::Permissions::from_mode(0o600)).unwrap();
        Sandbox {
            endpoint: Some(format!("https://{}", self.address)),
            ca_file: Some(base.join("ca.pem")),
            client_cert_file: Some(base.join("client.pem")),
            client_key_file: Some(base.join("key.pem")),
            bearer_token_file: Some(base.join("token")),
            ..Sandbox::default()
        }
    }
    fn client(&self, base: &Path) -> Client {
        Client::from_config(&self.credentials(base), Timeouts::default())
            .unwrap()
            .with_scope(scope())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.address);
        self.thread.take().unwrap().join().unwrap();
    }
}
fn directory() -> tempfile::TempDir {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-runtime/document-transport");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root.canonicalize().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_mtls_stream_submission_lookup_cancel_and_verified_binary_download() {
    let data = Bytes::from_static(b"distinct-document");
    let req = request(&data);
    let expected = req.request_digest().unwrap();
    let accepted = status(&req, "queued", b"");
    let done = status(&req, "succeeded", b"%PDF-real-fixture-binary\0\xff");
    let successful: Status = serde_json::from_value(done.clone()).unwrap();
    let cancelled = status(&req, "cancelled", b"");
    let expected_upload = Digest::of(&data);
    let fixture = Fixture::new(move |incoming| {
        assert_eq!(incoming.authorization, "Bearer test-token");
        assert_eq!(incoming.broker_id, scope().broker_id.as_str());
        assert_eq!(incoming.tenant_scope, scope().tenant_scope.as_str());
        match (incoming.method.as_str(), incoming.path.as_str()) {
            ("POST", "/v1/document-jobs") => {
                assert_eq!(incoming.data_sha256, expected_upload.as_str());
                assert!(incoming.size > data.len() as u64);
                let body: Request = serde_json::from_slice(&incoming.document_header).unwrap();
                assert_eq!(body.request_digest().unwrap(), expected);
                let mut reply = Reply::json(json!({"status":accepted,"reused":false}));
                reply.code = 202;
                reply
            }
            ("POST", "/v1/document-jobs/lookup") => Reply::json(done.clone()),
            ("POST", "/v1/document-jobs/cancel") => Reply::json(cancelled.clone()),
            ("POST", p) if p.ends_with("/cancel") => Reply::json(done.clone()), // cancelling completed success is a no-op
            ("GET", p) if p.contains("/artifacts/") => {
                let content = b"%PDF-real-fixture-binary\0\xff";
                Reply {
                    code: 200,
                    content_type: "application/octet-stream",
                    headers: vec![
                        (BROKER_HEADER.into(), scope().broker_id.to_string()),
                        (TENANT_HEADER.into(), scope().tenant_scope.to_string()),
                        ("X-Document-Job-ID".into(), ID.into()),
                        ("X-Artifact-SHA256".into(), Digest::of(content).to_string()),
                        ("X-Chunk-SHA256".into(), Digest::of(content).to_string()),
                        ("X-Artifact-Size".into(), content.len().to_string()),
                        ("X-Artifact-Offset".into(), "0".into()),
                        (
                            "Content-Disposition".into(),
                            "attachment; filename=\"output.pdf\"".into(),
                        ),
                    ],
                    data: content.to_vec(),
                    disconnect: false,
                    delay: Duration::ZERO,
                }
            }
            _ => Reply::json(done.clone()),
        }
    });
    let base = directory();
    let client = fixture.client(base.path());
    let submitted = client
        .submit(
            &req,
            vec![Upload {
                path: "input.docx".into(),
                data: Bytes::from_static(b"distinct-document"),
            }],
        )
        .await
        .unwrap();
    assert_eq!(submitted.status.state, State::Queued);
    let result = client.lookup(&req.idempotency_key).await.unwrap();
    result
        .cleanup_proof(&Binding::from_request(&req).unwrap())
        .unwrap();
    result.validate_outputs(&req.outputs).unwrap();
    assert_eq!(client.status(&result.id).await.unwrap().files, result.files);
    assert_eq!(
        client.cancel(&result.id).await.unwrap().state,
        State::Succeeded
    );
    assert!(
        client
            .cancel_key(&req.idempotency_key)
            .await
            .unwrap()
            .cleanup_proof(&Binding::from_request(&req).unwrap())
            .is_ok()
    );
    let mut output = Vec::new();
    client.download(&successful, 0, &mut output).await.unwrap();
    assert_eq!(output, b"%PDF-real-fixture-binary\0\xff");
    assert_eq!(fixture.calls.load(Ordering::Acquire), 6);
    assert!(fixture.errors.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_wrong_ca_hostname_and_client_identity() {
    let fixture = Fixture::new(|_| panic!("invalid TLS identity reached HTTP"));
    for kind in ["ca", "hostname", "client"] {
        let base = directory();
        let mut config = fixture.credentials(base.path());
        match kind {
            "ca" => {
                fs::copy(assets().join("other-ca.pem"), base.path().join("ca.pem")).unwrap();
            }
            "hostname" => {
                config.endpoint = Some(format!("https://localhost:{}", fixture.address.port()))
            }
            "client" => {
                fs::copy(
                    assets().join("wrong-client.pem"),
                    base.path().join("client.pem"),
                )
                .unwrap();
                fs::copy(
                    assets().join("wrong-client-key.pem"),
                    base.path().join("key.pem"),
                )
                .unwrap();
                fs::set_permissions(
                    base.path().join("key.pem"),
                    fs::Permissions::from_mode(0o600),
                )
                .unwrap();
            }
            _ => unreachable!(),
        }
        let client = Client::from_config(&config, Timeouts::default())
            .unwrap()
            .with_scope(scope());
        assert_eq!(
            client
                .lookup(&Key::parse("test").unwrap())
                .await
                .unwrap_err(),
            Error::Transport,
            "{kind}"
        );
    }
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirects_disconnects_and_timeouts_do_not_retry_or_prove_cleanup() {
    for kind in ["redirect", "disconnect", "timeout"] {
        let fixture = Fixture::new(move |_| {
            let mut reply = Reply::raw(302, b"{}");
            match kind {
                "redirect" => reply
                    .headers
                    .push(("Location".into(), "https://127.0.0.1:1/private".into())),
                "disconnect" => reply.disconnect = true,
                "timeout" => reply.delay = Duration::from_secs(2),
                _ => (),
            }
            reply
        });
        let base = directory();
        let config = fixture.credentials(base.path());
        let client = Client::from_config(
            &config,
            if kind == "timeout" {
                Timeouts {
                    control: Duration::from_secs(1),
                    connect: Duration::from_secs(1),
                    ..Timeouts::default()
                }
            } else {
                Timeouts::default()
            },
        )
        .unwrap()
        .with_scope(scope());
        let error = client
            .lookup(&Key::parse("stable").unwrap())
            .await
            .unwrap_err();
        assert_eq!(
            error,
            if kind == "redirect" {
                Error::Protocol
            } else {
                Error::Transport
            }
        );
        assert_eq!(fixture.calls.load(Ordering::Acquire), 1);
    }
}

#[test]
fn rejects_unsafe_credentials_and_endpoint_configuration_without_network() {
    let fixture = Fixture::new(|_| panic!("configuration error reached HTTP"));
    let base = directory();
    let original = fixture.credentials(base.path());
    for kind in [
        "world-readable",
        "symlink",
        "hardlink",
        "multiline",
        "large",
        "empty",
        "directory",
        "ancestor-symlink",
        "http",
        "userinfo",
        "path",
        "query",
    ] {
        let case = directory();
        let mut config = fixture.credentials(case.path());
        let token = case.path().join("token");
        match kind {
            "world-readable" => {
                fs::set_permissions(&token, fs::Permissions::from_mode(0o644)).unwrap()
            }
            "symlink" => {
                fs::remove_file(&token).unwrap();
                symlink(original.bearer_token_file.as_ref().unwrap(), &token).unwrap();
            }
            "hardlink" => {
                fs::remove_file(&token).unwrap();
                fs::hard_link(original.bearer_token_file.as_ref().unwrap(), &token).unwrap();
            }
            "multiline" => fs::write(&token, b"token\nother").unwrap(),
            "large" => fs::write(&token, vec![b'x'; 4097]).unwrap(),
            "empty" => fs::write(&token, []).unwrap(),
            "directory" => config.bearer_token_file = Some(case.path().to_owned()),
            "ancestor-symlink" => {
                symlink(base.path(), case.path().join("alias")).unwrap();
                config.bearer_token_file = Some(case.path().join("alias/token"));
            }
            "http" => config.endpoint = Some("http://127.0.0.1".into()),
            "userinfo" => config.endpoint = Some("https://secret@127.0.0.1".into()),
            "path" => config.endpoint = Some("https://127.0.0.1/private".into()),
            "query" => config.endpoint = Some("https://127.0.0.1?token=private".into()),
            _ => unreachable!(),
        }
        assert!(
            matches!(
                Client::from_config(&config, Timeouts::default()),
                Err(Error::Config)
            ),
            "{kind}"
        );
    }
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_duplicate_unknown_invalid_and_unbounded_control_responses() {
    for kind in [
        "duplicate",
        "unknown",
        "terminal-without-cleanup",
        "wrong-id",
        "unsafe-file",
        "long",
        "compressed",
    ] {
        let req = request(b"doc");
        let mut value = status(&req, "succeeded", b"%PDF-x");
        match kind {
            "unknown" => value["secret_path"] = "private".into(),
            "terminal-without-cleanup" => value["cleanup_confirmed"] = false.into(),
            "wrong-id" => value["id"] = "ffffffffffffffffffffffff".into(),
            "unsafe-file" => value["files"][0]["path"] = "../private".into(),
            _ => (),
        }
        let mut data = serde_json::to_vec(&value).unwrap();
        if kind == "duplicate" {
            data.splice(1..1, b"\"state\":\"succeeded\",".iter().copied());
        }
        if kind == "long" {
            data = vec![b' '; JSON_LIMIT + 1];
        }
        let fixture = Fixture::new(move |_| {
            let mut reply = Reply::raw(200, &data);
            if kind == "compressed" {
                reply
                    .headers
                    .push(("Content-Encoding".into(), "gzip".into()));
            }
            reply
        });
        let base = directory();
        let client = fixture.client(base.path());
        assert_eq!(
            client.status(&JobId::parse(ID).unwrap()).await.unwrap_err(),
            Error::Protocol,
            "{kind}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_errors_are_bounded_stable_and_not_cleanup_proof() {
    for (code, body, want) in [
        (404, "NOT_FOUND", Error::NotFound),
        (409, "IDEMPOTENCY_CONFLICT", Error::Conflict),
        (409, "RUNTIME_MISMATCH", Error::RuntimeMismatch),
        (409, "BROKER_MISMATCH", Error::BrokerMismatch),
        (409, "SCOPE_MISMATCH", Error::ScopeMismatch),
        (409, "SUBMISSION_CANCELLED", Error::SubmissionCancelled),
        (429, "BUSY", Error::Busy),
        (401, "UNAUTHORIZED", Error::Unauthorized),
        (503, "UNAVAILABLE", Error::Unavailable),
    ] {
        let fixture = Fixture::new(move |_| {
            let mut reply = Reply::json(json!({"code":body}));
            reply.code = code;
            reply
        });
        let base = directory();
        let client = fixture.client(base.path());
        assert_eq!(
            client
                .lookup(&Key::parse("stable").unwrap())
                .await
                .unwrap_err(),
            want
        );
    }
}

#[test]
fn validates_cancellation_fences_binding_and_document_budgets() {
    let req = request(b"doc");
    let mut fence = status(&req, "cancelled", b"");
    fence["request_sha256"] = "".into();
    fence["submission_fenced"] = true.into();
    fence["code"] = "SUBMISSION_CANCELLED".into();
    fence["duration_ms"] = 0.into();
    let status: Status = serde_json::from_value(fence.clone()).unwrap();
    let binding = Binding::from_request(&req).unwrap();
    let proof = status.cleanup_proof(&binding).unwrap();
    assert_eq!(proof.binding(), &binding);
    assert_eq!(proof.remote_id(), &status.id);
    assert_eq!(proof.state(), State::Cancelled);
    assert!(proof.submission_fenced());
    let mut historical = binding.clone();
    historical.runtime_revision = Digest::of(b"old-runtime");
    historical.remote_id = Some(JobId::parse("ffffffffffffffffffffffff").unwrap());
    status.cleanup_proof(&historical).unwrap();
    for field in ["cleanup_confirmed", "cancel_requested", "submission_fenced"] {
        let mut invalid = fence.clone();
        invalid[field] = false.into();
        assert!(
            serde_json::from_value::<Status>(invalid)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    for kind in [
        "input-file",
        "input-total",
        "output-total",
        "path",
        "duplicate",
        "network",
        "argv",
    ] {
        let mut invalid = req.clone();
        match kind {
            "input-file" => invalid.inputs[0].size_bytes = INPUT_FILE_LIMIT + 1,
            "input-total" => {
                invalid.inputs[0].size_bytes = INPUT_FILE_LIMIT;
                let mut second = invalid.inputs[0].clone();
                second.path = "second.docx".into();
                invalid.inputs.push(second);
            }
            "output-total" => invalid.outputs[0].max_bytes = OUTPUT_TOTAL_LIMIT + 1,
            "path" => invalid.inputs[0].path = "/private".into(),
            "duplicate" => invalid.inputs.push(invalid.inputs[0].clone()),
            "network" => invalid.run.network = "host".into(),
            "argv" => invalid.run.args.push("bad\ncommand".into()),
            _ => (),
        }
        assert_eq!(invalid.validate(), Err(Error::InvalidRequest), "{kind}");
    }
    for bad in ["../key", "", &"x".repeat(129)] {
        assert!(Key::parse(bad).is_err());
    }
}

#[test]
fn cleanup_proof_requires_the_complete_persisted_intent() {
    let req = request(b"doc");
    let mut binding = Binding::from_request(&req).unwrap();
    binding.remote_id = Some(JobId::parse(ID).unwrap());
    let success = status(&req, "succeeded", b"%PDF-x");
    let accepted: Status = serde_json::from_value(success.clone()).unwrap();
    assert!(
        !accepted
            .cleanup_proof(&binding)
            .unwrap()
            .submission_fenced()
    );
    for kind in [
        "broker", "tenant", "key", "runtime", "request", "id", "running",
    ] {
        let mut invalid = success.clone();
        match kind {
            "broker" => invalid["broker_id"] = Digest::of(b"other-broker").to_string().into(),
            "tenant" => invalid["tenant_scope"] = Digest::of(b"other-tenant").to_string().into(),
            "key" => invalid["idempotency_sha256"] = Digest::of(b"other-key").to_string().into(),
            "runtime" => {
                invalid["runtime_revision"] = Digest::of(b"other-runtime").to_string().into()
            }
            "request" => {
                invalid["request_sha256"] = Digest::of(b"other-request").to_string().into()
            }
            "id" => invalid["id"] = "ffffffffffffffffffffffff".into(),
            "running" => invalid = status(&req, "running", b""),
            _ => unreachable!(),
        }
        let invalid: Status = serde_json::from_value(invalid).unwrap();
        assert!(invalid.cleanup_proof(&binding).is_err(), "{kind}");
    }
    let mut fence = status(&req, "cancelled", b"");
    fence["submission_fenced"] = true.into();
    fence["request_sha256"] = "".into();
    fence["code"] = "SUBMISSION_CANCELLED".into();
    fence["duration_ms"] = 0.into();
    for field in ["broker_id", "tenant_scope", "idempotency_sha256"] {
        let mut wrong = fence.clone();
        wrong[field] = Digest::of(b"unrelated").to_string().into();
        let wrong: Status = serde_json::from_value(wrong).unwrap();
        assert!(wrong.cleanup_proof(&binding).is_err(), "{field}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unpinned_client_cannot_operate_and_discovery_cannot_repin_existing_jobs() {
    let policy = json!({"broker_id":Digest::of(b"new-broker"),"tenant_scope":scope().tenant_scope,"protocol":PROTOCOL,"backend":"firecracker-linux",
        "runtime_revision":hash(),"max_input_file_bytes":INPUT_FILE_LIMIT,"max_input_total_bytes":INPUT_TOTAL_LIMIT,
        "max_output_total_bytes":OUTPUT_TOTAL_LIMIT,"max_chunk_bytes":CHUNK_LIMIT,"max_concurrent":2});
    let fixture = Fixture::new(move |raw| {
        assert_eq!(raw.path, "/v1/document-policy");
        Reply::json(policy.clone())
    });
    let base = directory();
    let client =
        Client::from_config(&fixture.credentials(base.path()), Timeouts::default()).unwrap();
    let key = Key::parse("stable-key").unwrap();
    let id = JobId::parse(ID).unwrap();
    assert_eq!(client.lookup(&key).await.unwrap_err(), Error::Unpinned);
    assert_eq!(client.cancel_key(&key).await.unwrap_err(), Error::Unpinned);
    assert_eq!(client.status(&id).await.unwrap_err(), Error::Unpinned);
    assert_eq!(client.cancel(&id).await.unwrap_err(), Error::Unpinned);
    assert!(matches!(
        client.submit(&request(b"doc"), vec![]).await,
        Err(Error::Unpinned)
    ));
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    let new_policy = client.policy().await.unwrap();
    assert_ne!(new_policy.broker_id, scope().broker_id);
    // Discovery alone leaves this client unpinned; the old binding still
    // explicitly targets its original scope and cannot accept the new policy.
    assert_eq!(client.cancel_key(&key).await.unwrap_err(), Error::Unpinned);
    assert!(matches!(
        client.with_scope(scope()).policy().await,
        Err(Error::BrokerMismatch)
    ));
    assert_eq!(fixture.calls.load(Ordering::Acquire), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lookup_and_key_cancellation_reject_unrelated_terminal_records() {
    for (field, want) in [
        ("broker_id", Error::BrokerMismatch),
        ("tenant_scope", Error::ScopeMismatch),
        ("idempotency_sha256", Error::Protocol),
    ] {
        let mut value = status(&request(b"doc"), "cancelled", b"");
        value[field] = Digest::of(b"unrelated").to_string().into();
        let fixture = Fixture::new(move |_| Reply::json(value.clone()));
        let base = directory();
        let client = fixture.client(base.path());
        let key = Key::parse("stable-key").unwrap();
        assert_eq!(client.lookup(&key).await.unwrap_err(), want, "{field}");
        assert_eq!(client.cancel_key(&key).await.unwrap_err(), want, "{field}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_download_rejects_wrong_job_range_size_name_chunk_or_whole_hash() {
    for kind in [
        "job",
        "offset",
        "size",
        "name",
        "chunk",
        "whole",
        "short",
        "broker",
        "tenant",
        "duplicate-origin",
        "missing-origin",
    ] {
        let req = request(b"doc");
        let mut value = status(&req, "succeeded", b"%PDF-bytes");
        if kind == "whole" {
            value["files"][0]["sha256"] = Digest::of(b"different-document").to_string().into();
        }
        let metadata: Status = serde_json::from_value(value).unwrap();
        let file = metadata.files[0].clone();
        let fixture = Fixture::new(move |incoming| {
            assert!(incoming.path.ends_with("?offset=0&length=10"));
            let mut headers = vec![
                ("X-Document-Job-ID".into(), ID.into()),
                ("X-Artifact-SHA256".into(), file.sha256.to_string()),
                (
                    "X-Chunk-SHA256".into(),
                    Digest::of(b"%PDF-bytes").to_string(),
                ),
                ("X-Artifact-Size".into(), "10".into()),
                ("X-Artifact-Offset".into(), "0".into()),
                (
                    "Content-Disposition".into(),
                    "attachment; filename=\"output.pdf\"".into(),
                ),
            ];
            headers.push((BROKER_HEADER.into(), scope().broker_id.to_string()));
            headers.push((TENANT_HEADER.into(), scope().tenant_scope.to_string()));
            match kind {
                "job" => headers[0].1 = "ffffffffffffffffffffffff".into(),
                "offset" => headers[4].1 = "1".into(),
                "size" => headers[3].1 = "11".into(),
                "name" => headers[5].1 = "attachment; filename=\"../private\"".into(),
                "chunk" => headers[2].1 = Digest::of(b"wrong-chunk").to_string(),
                "broker" => headers[6].1 = Digest::of(b"other-broker").to_string(),
                "tenant" => headers[7].1 = Digest::of(b"other-tenant").to_string(),
                "duplicate-origin" => {
                    headers.push((BROKER_HEADER.into(), scope().broker_id.to_string()))
                }
                "missing-origin" => {
                    headers.remove(6);
                }
                _ => (),
            }
            Reply {
                code: 200,
                content_type: "application/octet-stream",
                headers,
                data: if kind == "short" {
                    b"short".to_vec()
                } else {
                    b"%PDF-bytes".to_vec()
                },
                disconnect: false,
                delay: Duration::ZERO,
            }
        });
        let base = directory();
        let client = fixture.client(base.path());
        let mut unpublished = Vec::new();
        assert_eq!(
            client
                .download(&metadata, 0, &mut unpublished)
                .await
                .unwrap_err(),
            Error::Protocol,
            "{kind}"
        );
        if kind != "whole" {
            assert!(unpublished.is_empty(), "unverified chunk reached output");
        }
    }
}

fn production_capabilities() -> Value {
    json!({"protocol":"osv-sandbox-capabilities/v1","backend":"firecracker-linux","workload":"linux-process","stage":"production", "guest_result_protocol":"fc-agent/v1",
        "artifact_authenticated":true,"artifact_manifest_protocol":"osv-sandbox-artifacts/v5","artifact_manifest_sha256":Digest::of(b"signed-manifest"),
        "template_id":"office-template","code_languages":["python"],"code_runtime":{},
        "allowed_entrypoints":["/usr/local/bin/lomcp-office"],"methods":["GET /v1/document-policy","POST /v1/document-jobs","POST /v1/document-jobs/lookup","POST /v1/document-jobs/cancel",
        "GET /v1/document-jobs/{id}","POST /v1/document-jobs/{id}/cancel","GET /v1/document-jobs/{id}/artifacts/{index}"],
        "features":{"code_contexts":true,"network_fetch":false,"session_listing":false,"session_timeout_update":false,"interactive_stdin":false,
        "one_shot_job":true,"argv":true,"stdout":true,"stderr":true,"exit_code":true,"timeout":true,"cancellation":true,"input_files":true,
        "stdin":false,"environment":false,"working_directory":false,"streaming_output":false,"persistent_workspace":false,
        "sessions":false,"background_commands":false,"session_environment":false,"session_working_directory":false,"session_files":false,
        "file_watch":true,"recursive_file_watch":true,"file_watch_entry":true,
        "network_egress":false,"pause_resume":false,"snapshots":false,"port_forward":false,"warm_pool":false},
        "limits":{"code_contexts":2,"code_execution_ids":16,"code_source_bytes":65536,"code_output_bytes":65536,"code_event_page":16,
        "file_watch_active":2,"file_watch_history":32,"file_watch_events":32,"file_watch_bytes":65536,"file_watch_page":16,"file_watch_directories":64,
        "max_concurrent":2,"max_arguments":64,"max_argument_bytes":32768,"max_input_files":64,"max_input_bytes":524288,"max_output_bytes":1048576,
        "max_timeout_ms":1800000,"min_memory_mib":16,"max_memory_mib":4096,"max_vcpus":4,
        "session_max_ttl_ms":0,"session_file_max_bytes":0,"command_history":0,"command_output_events":0,"command_output_bytes":0}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_reachability_cannot_enable_unsigned_wrong_backend_or_unready_documents() {
    for kind in [
        "valid",
        "policy-limit",
        "diagnostic",
        "backend",
        "unsigned",
        "manifest",
        "method",
        "entrypoint",
        "egress",
        "concurrency",
        "unready",
    ] {
        let mut caps = production_capabilities();
        let mut policy = json!({"broker_id":scope().broker_id,"tenant_scope":scope().tenant_scope,"protocol":PROTOCOL,"backend":"firecracker-linux","runtime_revision":hash(),"max_input_file_bytes":INPUT_FILE_LIMIT,
            "max_input_total_bytes":INPUT_TOTAL_LIMIT,"max_output_total_bytes":OUTPUT_TOTAL_LIMIT,"max_chunk_bytes":CHUNK_LIMIT,"max_concurrent":2});
        match kind {
            "policy-limit" => policy["max_input_file_bytes"] = 1024.into(),
            "diagnostic" => caps["stage"] = "diagnostic".into(),
            "backend" => caps["backend"] = "firecracker-osv".into(),
            "unsigned" => caps["artifact_authenticated"] = false.into(),
            "manifest" => caps["artifact_manifest_protocol"] = "unknown".into(),
            "method" => drop(caps["methods"].as_array_mut().unwrap().remove(3)),
            "entrypoint" => caps["allowed_entrypoints"] = json!([]),
            "egress" => caps["features"]["network_egress"] = true.into(),
            "concurrency" => caps["limits"]["max_concurrent"] = 1.into(),
            _ => (),
        }
        let fixture = Fixture::new(move |incoming| match incoming.path.as_str() {
            "/v1/document-policy" => Reply::json(policy.clone()),
            "/v1/capabilities" => Reply::json(caps.clone()),
            "/readyz" => {
                let mut reply =
                    Reply::json(json!({"status":if kind=="unready" {"not-ready"} else {"ready"}}));
                if kind == "unready" {
                    reply.code = 503;
                }
                reply
            }
            _ => panic!("unexpected discovery route"),
        });
        let base = directory();
        let client = fixture.client(base.path());
        let result = client.discover("/usr/local/bin/lomcp-office").await;
        if kind == "valid" {
            assert!(result.is_ok());
        } else {
            assert!(result.is_err(), "{kind}");
        }
    }
}
