#![cfg(unix)]
use lomcp_workspace::{ArtifactId, Digest, Error, StorageConfig, TenantId, Workspace};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Server {
    endpoint: String,
    requests: Arc<Mutex<Vec<String>>>,
    bodies: Arc<Mutex<Vec<Vec<u8>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Server {
    fn new(responses: Vec<Option<Vec<u8>>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let captured_bodies = bodies.clone();
        let thread = std::thread::spawn(move || {
            for response in responses {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(2))
                        }
                        _ => return,
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let (request, body) = read_request(&mut stream);
                captured.lock().unwrap().push(request);
                captured_bodies.lock().unwrap().push(body);
                if let Some(response) = response {
                    let _ = stream.write_all(&response);
                }
            }
        });
        Self {
            endpoint,
            requests,
            bodies,
            thread: Some(thread),
        }
    }
    fn finish(mut self) -> Vec<String> {
        self.thread.take().unwrap().join().unwrap();
        self.requests.lock().unwrap().clone()
    }
}
fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    let end = loop {
        let mut buf = [0; 1024];
        let count = stream.read(&mut buf).unwrap();
        assert!(count > 0 && bytes.len() < 32768);
        bytes.extend_from_slice(&buf[..count]);
        if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
    let size = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    assert!(size <= 1024);
    while bytes.len() < end + size {
        let mut buf = [0; 1024];
        let count = stream.read(&mut buf).unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&buf[..count]);
    }
    (head, bytes[end..end + size].to_vec())
}
fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n").into_bytes();
    bytes.extend_from_slice(body);
    bytes
}
fn get(body: &[u8]) -> Vec<u8> {
    response(
        "200 OK",
        &format!(
            "Content-Length: {}\r\nETag: \"opaque\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n",
            body.len()
        ),
        body,
    )
}
fn open_workspace(temp: &tempfile::TempDir, endpoint: &str) -> Workspace {
    use std::os::unix::fs::PermissionsExt;
    let credentials = temp.path().join("credentials.json");
    std::fs::write(
        &credentials,
        r#"{"access_key_id":"test-access","secret_access_key":"test-private-secret"}"#,
    )
    .unwrap();
    std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o600)).unwrap();
    let config:StorageConfig=serde_json::from_value(serde_json::json!({"backend":"s3","endpoint":endpoint,
        "bucket":"protocol-tests","region":"us-east-1","prefix":"isolated","credentials_file":credentials,
        "allow_http":true,"timeout_secs":2})).unwrap();
    Workspace::open_with_storage(&temp.path().canonicalize().unwrap().join("data"), &config)
        .unwrap()
}
fn tenant() -> TenantId {
    TenantId::parse("tenant-a").unwrap()
}

#[test]
fn remote_ranges_are_bounded_and_bound_to_recorded_total_size() {
    let server = Server::new(vec![Some(response(
        "206 Partial Content",
        "Content-Length: 3\r\nContent-Range: bytes 2-4/10\r\nETag: \"opaque\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n",
        b"234",
    ))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    let files = workspace.tenant(&tenant()).unwrap();
    assert_eq!(
        files
            .read_artifact_chunk(
                &ArtifactId::parse(format!("out_{}", ulid::Ulid::generate())).unwrap(),
                10,
                2,
                3
            )
            .unwrap(),
        b"234"
    );
    let captured = server.finish();
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0]
            .to_ascii_lowercase()
            .contains("range: bytes=2-4")
    );
    assert!(captured[0].starts_with("GET /protocol-tests/isolated/tenants/tenant-a/outputs/out_"));
}
#[test]
fn oversized_truncated_and_ignored_range_responses_never_escape_the_byte_boundary() {
    for reply in [
        get(b"0123456789"),
        response(
            "206 Partial Content",
            "Content-Length: 3\r\nContent-Range: bytes 2-4/11\r\nETag: \"opaque\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n",
            b"234",
        ),
        response(
            "206 Partial Content",
            "Content-Length: 3\r\nContent-Range: bytes 2-4/10\r\nETag: \"opaque\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n",
            b"23",
        ),
    ] {
        let server = Server::new(vec![Some(reply)]);
        let temp = tempfile::tempdir().unwrap();
        let workspace = open_workspace(&temp, &server.endpoint);
        assert!(
            workspace
                .tenant(&tenant())
                .unwrap()
                .read_artifact_chunk(
                    &ArtifactId::parse(format!("out_{}", ulid::Ulid::generate())).unwrap(),
                    10,
                    2,
                    3
                )
                .is_err()
        );
        assert_eq!(server.finish().len(), 1);
    }
    let server = Server::new(vec![Some(get(b"oversized"))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    assert!(matches!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .read_cas(&Digest::of(b"oversized"), 3),
        Err(Error::TooLarge)
    ));
    server.finish();
}
#[test]
fn a_lost_put_ack_is_verified_without_replaying_or_overwriting_the_object() {
    let server = Server::new(vec![None, Some(get(b"result"))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    let receipt = workspace
        .tenant(&tenant())
        .unwrap()
        .publish_artifact(b"result", 100)
        .unwrap();
    assert_eq!(receipt.digest(), &Digest::of(b"result"));
    let captured = server.finish();
    assert_eq!(captured.len(), 2);
    assert!(
        captured[0].starts_with("PUT ")
            && captured[0]
                .to_ascii_lowercase()
                .contains("if-none-match: *")
    );
    assert!(captured[1].starts_with("GET "));
}
#[test]
fn a_missing_object_after_a_disconnected_put_remains_uncertain() {
    let server = Server::new(vec![
        None,
        Some(response("404 Not Found", "Content-Length: 0\r\n", b"")),
    ]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    assert!(matches!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .publish_artifact(b"result", 100),
        Err(Error::StorageUncertain)
    ));
    assert_eq!(
        server
            .finish()
            .iter()
            .filter(|r| r.starts_with("PUT "))
            .count(),
        1
    );
}
#[test]
fn redirect_targets_never_receive_signed_requests_and_errors_are_redacted() {
    let trap = TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let server = Server::new(vec![Some(response(
        "302 Found",
        &format!(
            "Location: http://{}/capture\r\nContent-Length: 0\r\n",
            trap.local_addr().unwrap()
        ),
        b"",
    ))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    let error = workspace
        .tenant(&tenant())
        .unwrap()
        .read_cas(&Digest::of(b"data"), 100)
        .unwrap_err();
    let rendered = format!("{error:?} {error}");
    assert!(
        !rendered.contains("test-private-secret")
            && !rendered.contains("test-access")
            && !rendered.contains(&server.endpoint)
    );
    assert!(matches!(trap.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    assert_eq!(server.finish().len(), 1);
}
#[test]
fn failed_delete_never_yields_a_confirmation_and_corrupt_cas_is_rejected() {
    let server = Server::new(vec![Some(response(
        "503 Service Unavailable",
        "Content-Length: 0\r\n",
        b"",
    ))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    assert!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .delete_artifact(&ArtifactId::parse(format!("out_{}", ulid::Ulid::generate())).unwrap())
            .is_err()
    );
    assert_eq!(server.finish().len(), 1);
    let server = Server::new(vec![Some(get(b"corrupt"))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    assert!(matches!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .read_cas(&Digest::of(b"expected"), 100),
        Err(Error::Integrity)
    ));
    server.finish();
}

#[test]
fn oversized_storage_error_bodies_are_rejected_before_sdk_collection() {
    let server = Server::new(vec![Some(response(
        "503 Service Unavailable",
        "Content-Length: 1048576000\r\n",
        b"",
    ))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    assert!(matches!(
        workspace
            .tenant(&tenant())
            .unwrap()
            .read_cas(&Digest::of(b"expected"), 100),
        Err(Error::StorageUnavailable)
    ));
    assert_eq!(server.finish().len(), 1);
}

#[test]
fn private_credentials_refuse_public_files_links_and_unknown_fields_without_network() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let credentials = temp.path().join("credentials.json");
    let original = r#"{"access_key_id":"test-access","secret_access_key":"test-private-secret"}"#;
    std::fs::write(&credentials, original).unwrap();
    let config = |file: &std::path::Path| {
        serde_json::from_value::<StorageConfig>(
            serde_json::json!({"backend":"s3","endpoint":"http://127.0.0.1:1",
        "bucket":"protocol-tests","region":"us-east-1","prefix":"isolated","credentials_file":file,
        "allow_http":true,"timeout_secs":2}),
        )
        .unwrap()
    };
    std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        Workspace::open_with_storage(&temp.path().join("public"), &config(&credentials)).is_err()
    );
    std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o600)).unwrap();
    let linked = temp.path().join("link.json");
    symlink(&credentials, &linked).unwrap();
    assert!(Workspace::open_with_storage(&temp.path().join("symlink"), &config(&linked)).is_err());
    let hard = temp.path().join("hard.json");
    std::fs::hard_link(&credentials, &hard).unwrap();
    assert!(
        Workspace::open_with_storage(&temp.path().join("hardlink"), &config(&credentials)).is_err()
    );
    std::fs::remove_file(hard).unwrap();
    std::fs::write(&credentials,r#"{"access_key_id":"test-access","secret_access_key":"test-private-secret","unexpected":true}"#).unwrap();
    assert!(
        Workspace::open_with_storage(&temp.path().join("unknown"), &config(&credentials)).is_err()
    );
}

fn fence_identity(original: &[u8]) -> (ArtifactId, Digest, String, Vec<u8>) {
    let id = ArtifactId::parse(format!("out_{}", ulid::Ulid::generate())).unwrap();
    let digest = Digest::of(original);
    let deployment = ulid::Ulid::generate().to_string();
    let marker =
        format!("LOMCP_OBJECT_FENCE/v1\n{deployment}\ntenant-a\n{id}\n{digest}\n").into_bytes();
    (id, digest, deployment, marker)
}

#[test]
fn permanent_fence_uses_create_for_absence_and_update_only_for_verified_original() {
    let original = b"original";
    for exists in [false, true] {
        let (id, digest, deployment, marker) = fence_identity(original);
        let first = if exists {
            get(original)
        } else {
            response("404 Not Found", "Content-Length: 0\r\n", b"")
        };
        let server = Server::new(vec![
            Some(first),
            Some(response(
                "200 OK",
                "Content-Length: 0\r\nETag: \"new\"\r\n",
                b"",
            )),
            Some(get(&marker)),
        ]);
        let bodies = server.bodies.clone();
        let temp = tempfile::tempdir().unwrap();
        let workspace = open_workspace(&temp, &server.endpoint);
        let plan = workspace
            .plan_fence(&tenant(), &id, &digest, original.len() as u64, &deployment)
            .unwrap();
        let receipt = workspace
            .tenant(&tenant())
            .unwrap()
            .install_fence(plan)
            .unwrap();
        assert!(workspace.owns_fence(&tenant(), &receipt));
        assert_eq!(receipt.marker_digest(), Digest::of(&marker));
        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|r| !r.starts_with("DELETE ")));
        let put = requests[1].to_ascii_lowercase();
        assert!(put.starts_with("put "));
        assert!(put.contains(if exists {
            "if-match: \"opaque\""
        } else {
            "if-none-match: *"
        }));
        assert_eq!(bodies.lock().unwrap()[1], marker);
    }
}

#[test]
fn fence_reconciles_a_lost_marker_ack_and_a_late_original_winning_create() {
    let original = b"original";
    for race in [false, true] {
        let (id, digest, deployment, marker) = fence_identity(original);
        let absent = response("404 Not Found", "Content-Length: 0\r\n", b"");
        let responses = if race {
            vec![
                Some(absent),
                Some(response(
                    "412 Precondition Failed",
                    "Content-Length: 0\r\n",
                    b"",
                )),
                Some(get(original)),
                Some(response("200 OK", "Content-Length: 0\r\n", b"")),
                Some(get(&marker)),
            ]
        } else {
            vec![Some(absent), None, Some(get(&marker))]
        };
        let server = Server::new(responses);
        let temp = tempfile::tempdir().unwrap();
        let workspace = open_workspace(&temp, &server.endpoint);
        let plan = workspace
            .plan_fence(&tenant(), &id, &digest, original.len() as u64, &deployment)
            .unwrap();
        workspace
            .tenant(&tenant())
            .unwrap()
            .install_fence(plan)
            .unwrap();
        let requests = server.finish();
        assert_eq!(requests.len(), if race { 5 } else { 3 });
        if race {
            assert!(
                requests[3]
                    .to_ascii_lowercase()
                    .contains("if-match: \"opaque\"")
            );
        }
    }
}

#[test]
fn fence_never_overwrites_unexpected_content_or_retries_without_a_bound() {
    let (id, digest, deployment, _) = fence_identity(b"expected");
    let server = Server::new(vec![Some(get(b"wrong"))]);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    let plan = workspace
        .plan_fence(&tenant(), &id, &digest, 8, &deployment)
        .unwrap();
    assert!(matches!(
        workspace.tenant(&tenant()).unwrap().install_fence(plan),
        Err(Error::Integrity)
    ));
    assert_eq!(server.finish().len(), 1);
    let mut responses = Vec::new();
    for _ in 0..3 {
        responses.push(Some(response(
            "404 Not Found",
            "Content-Length: 0\r\n",
            b"",
        )));
        responses.push(Some(response(
            "503 Service Unavailable",
            "Content-Length: 0\r\n",
            b"",
        )));
    }
    responses.push(Some(response(
        "404 Not Found",
        "Content-Length: 0\r\n",
        b"",
    )));
    let server = Server::new(responses);
    let temp = tempfile::tempdir().unwrap();
    let workspace = open_workspace(&temp, &server.endpoint);
    let plan = workspace
        .plan_fence(&tenant(), &id, &digest, 8, &deployment)
        .unwrap();
    assert!(matches!(
        workspace.tenant(&tenant()).unwrap().install_fence(plan),
        Err(Error::StorageUncertain)
    ));
    let requests = server.finish();
    assert_eq!(requests.len(), 7);
    assert_eq!(requests.iter().filter(|r| r.starts_with("PUT ")).count(), 3);
}
