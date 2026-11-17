//! Test driver for the actual locked Go broker. Not an Agent example or an
//! office execution backend. Run through scripts/verify_document_client.py.
use bytes::Bytes;
use lo_bridge::document::*;
use lomcp_workspace::Digest;
use std::{path::PathBuf, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(std::env::args_os().nth(1).ok_or("test config path")?);
    let config = lomcp_config::Config::load(&path)?;
    let client = Client::from_config(&config.sandbox, Timeouts::default())?;
    let policy = client.policy().await?;
    let client = client.with_scope(policy.scope());
    assert!(matches!(
        client.discover("/lo").await,
        Err(Error::Unavailable | Error::Protocol)
    ));
    let data = Bytes::from(vec![0xa7; INPUT_FILE_LIMIT as usize]);
    let input = Upload {
        path: "input.docx".into(),
        data: data.clone(),
    };
    let request = Request {
        protocol: PROTOCOL.into(),
        broker_id: policy.broker_id.clone(),
        tenant_scope: policy.tenant_scope.clone(),
        idempotency_key: Key::parse("rust-cross-language")?,
        runtime_revision: policy.runtime_revision.clone(),
        run: Run {
            entrypoint: "/lo".into(),
            backend: "firecracker-linux".into(),
            artifact_manifest_sha256: Digest::of(b"fixture-manifest"),
            args: vec!["中文<&>\u{2028}\u{2029}".into()],
            environment: Default::default(),
            cwd: String::new(),
            stdin: None,
            memory_mib: 128,
            vcpus: 1,
            timeout_ms: 1000,
            network: "none".into(),
        },
        inputs: vec![input.metadata()],
        outputs: vec![Output {
            path: "output.pdf".into(),
            max_bytes: 2 << 20,
        }],
    };
    let mut binding = Binding::from_request(&request)?;
    let submitted = client.submit(&request, vec![input]).await?;
    let id = submitted.status.id;
    binding.remote_id = Some(id.clone());
    let mut status = client.status(&id).await?;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !status.state.terminal() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        status = client.status(&id).await?;
    }
    status.cleanup_proof(&binding)?;
    status.validate_outputs(&request.outputs)?;
    let mut artifact = Vec::new();
    client.download(&status, 0, &mut artifact).await?;
    assert_eq!(artifact, b"%PDF-cross-language-fixture\0\xff\n");
    let replay = client
        .submit(
            &request,
            vec![Upload {
                path: "input.docx".into(),
                data,
            }],
        )
        .await?;
    assert!(replay.reused);
    assert_eq!(replay.status.id, id);
    assert_eq!(client.lookup(&request.idempotency_key).await?.id, id);
    client.cancel(&id).await?.cleanup_proof(&binding)?;
    client
        .cancel_key(&request.idempotency_key)
        .await?
        .cleanup_proof(&binding)?;
    let key = Key::parse("fence-before-late-upload")?;
    let fence = client.cancel_key(&key).await?;
    assert!(fence.submission_fenced);
    let tiny = Bytes::from_static(b"late");
    let mut late = request.clone();
    late.idempotency_key = key;
    late.inputs = vec![
        Upload {
            path: "input.docx".into(),
            data: tiny.clone(),
        }
        .metadata(),
    ];
    fence.cleanup_proof(&Binding::from_request(&late)?)?;
    assert!(matches!(
        client
            .submit(
                &late,
                vec![Upload {
                    path: "input.docx".into(),
                    data: tiny
                }]
            )
            .await,
        Err(Error::SubmissionCancelled)
    ));
    println!(
        "{}",
        serde_json::json!({"status":"passed","scope":"real Rust HTTPS/mTLS -> Go HTTP/Unix durable broker -> explicit execution fixture",
        "streamed_input_bytes":INPUT_FILE_LIMIT,"idempotent_replay":true,"go_request_digest_matches":true,"unicode_html_line_separator_args":true,
        "artifact_sha_and_binding":true,"durable_cancel_fence_rejects_late_submit":true,"real_firecracker":false,"real_libreoffice":false})
    );
    Ok(())
}
