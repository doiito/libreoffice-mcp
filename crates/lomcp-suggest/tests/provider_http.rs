mod common;
use common::*;
use lomcp_suggest::{
    Policy,
    provider::{Format, HttpProvider, Protocol, Provider, ProviderError},
    run::{self, Budget, Cancellation},
};
use serde_json::{Value, json};
use std::time::Duration;

#[test]
fn non_secret_configuration_validation_never_requires_a_key_source() {
    let mut c = config(
        "https://provider.example/v1/chat/completions".into(),
        Protocol::OpenAiChat,
    );
    c.api_key_env = "KEY_THAT_IS_INTENTIONALLY_NOT_READ".into();
    c.validate().unwrap();

    c.endpoint = "http://provider.example/v1/chat/completions".into();
    assert_eq!(c.validate().unwrap_err(), ProviderError::Configuration);
}

#[tokio::test]
async fn actual_http_protocols_use_correct_auth_framing_schema_and_only_redacted_data() {
    for protocol in [Protocol::OpenAiChat, Protocol::AnthropicMessages] {
        let server = Server::start(vec![Reply::json(envelope(protocol))]);
        let provider = HttpProvider::new(config(server.endpoint.clone(), protocol), |_| {
            Some("synthetic-unit-secret".into())
        })
        .unwrap();
        let p = plan("project: EAST; email: contact@example.com; phone: 13800138000");
        let completion = provider.complete(&p.batches[0]).await.unwrap();
        assert_eq!(completion.usage.total().unwrap(), 120);
        assert_eq!(completion.content(), content());
        let (headers, body) = server.request();
        assert!(headers.contains("content-type: application/json"));
        let raw = body.to_string();
        assert!(!raw.contains("contact@example.com") && !raw.contains("13800138000"));
        assert!(raw.contains("LOMCP_REDACTED"));
        assert_eq!(body["stream"], false);
        assert_eq!(body["model"], "operator-model");
        if protocol == Protocol::OpenAiChat {
            assert!(headers.contains("authorization: bearer synthetic-unit-secret"));
            assert!(!headers.contains("x-api-key"));
            assert_eq!(body["response_format"]["type"], "json_schema");
            assert_eq!(body["max_completion_tokens"], 2048);
            assert_eq!(body["store"], false);
        } else {
            assert!(headers.contains("x-api-key: synthetic-unit-secret"));
            assert!(headers.contains("anthropic-version: 2026-10-21"));
            assert!(!headers.contains("authorization:"));
            assert_eq!(body["max_tokens"], 2048);
            assert_eq!(body["output_config"]["format"]["type"], "json_schema");
        }
    }
}
#[test]
fn unsafe_endpoints_authentication_sources_and_implicit_format_downgrades_are_rejected() {
    for endpoint in [
        "http://example.com/v1",
        "http://localhost/v1",
        "http://169.254.169.254/latest/meta-data",
        "https://user:secret@example.com/v1",
        "https://example.com/v1?key=secret",
        "https://example.com/v1#fragment",
        "file:///etc/passwd",
    ] {
        let mut touched = false;
        assert!(
            HttpProvider::new(config(endpoint.into(), Protocol::OpenAiChat), |_| {
                touched = true;
                Some("secret".into())
            })
            .is_err()
        );
        assert!(!touched);
    }
    let mut c = config("http://127.0.0.1/v1".into(), Protocol::OpenAiChat);
    c.allow_loopback_http = false;
    assert!(HttpProvider::new(c, |_| Some("secret".into())).is_err());
    let mut c = config("http://127.0.0.1/v1".into(), Protocol::AnthropicMessages);
    c.format = Format::JsonObject;
    assert!(HttpProvider::new(c, |_| Some("secret".into())).is_err());
    assert!(
        HttpProvider::new(
            config("https://example.com/v1".into(), Protocol::OpenAiChat),
            |_| Some("line\r\ninjection".into())
        )
        .is_err()
    );
}
#[tokio::test]
async fn protocol_completion_refusal_truncation_tools_duplicates_and_usage_are_checked() {
    for protocol in [Protocol::OpenAiChat, Protocol::AnthropicMessages] {
        let mut cases = Vec::<(Value, ProviderError)>::new();
        let normal = envelope(protocol);
        if protocol == Protocol::OpenAiChat {
            for (pointer, value, error) in [
                (
                    "/choices/0/finish_reason",
                    json!("length"),
                    ProviderError::Truncated,
                ),
                (
                    "/choices/0/finish_reason",
                    json!("content_filter"),
                    ProviderError::Refusal,
                ),
                (
                    "/choices/0/message/role",
                    json!("user"),
                    ProviderError::Protocol,
                ),
                ("/usage/total_tokens", json!(121), ProviderError::Protocol),
            ] {
                let mut v = normal.clone();
                *v.pointer_mut(pointer).unwrap() = value;
                cases.push((v, error));
            }
            let mut v = normal.clone();
            v["choices"][0]["message"]["refusal"] = json!("declined");
            cases.push((v, ProviderError::Refusal));
            let mut v = normal.clone();
            v["choices"][0]["message"]["tool_calls"] = json!([{"type":"function"}]);
            cases.push((v, ProviderError::Protocol));
        } else {
            for (pointer, value, error) in [
                (
                    "/stop_reason",
                    json!("max_tokens"),
                    ProviderError::Truncated,
                ),
                ("/stop_reason", json!("tool_use"), ProviderError::Protocol),
                (
                    "/content/0/type",
                    json!("tool_use"),
                    ProviderError::Protocol,
                ),
                (
                    "/usage/cache_read_input_tokens",
                    json!("invalid"),
                    ProviderError::Protocol,
                ),
            ] {
                let mut v = normal.clone();
                *v.pointer_mut(pointer).unwrap() = value;
                cases.push((v, error));
            }
            let mut v = normal.clone();
            v["stop_details"] = json!({"type":"refusal"});
            cases.push((v, ProviderError::Refusal));
        }
        let mut v = normal.clone();
        v.as_object_mut().unwrap().remove("usage");
        cases.push((v, ProviderError::Protocol));
        for (body, expected) in cases {
            let server = Server::start(vec![Reply::json(body)]);
            let provider = HttpProvider::new(config(server.endpoint.clone(), protocol), |_| {
                Some("secret".into())
            })
            .unwrap();
            let p = plan("project: EAST;");
            let failure = provider
                .complete(&p.batches[0])
                .await
                .err()
                .expect("invalid envelope cannot succeed");
            assert_eq!(failure.code, expected);
            assert!(!failure.retryable());
        }
    }
    let mut reply = Reply::json(json!({}));
    reply.body = br#"{"choices":[],"choices":[],"usage":{}}"#.to_vec();
    let server = Server::start(vec![reply]);
    let provider = HttpProvider::new(
        config(server.endpoint.clone(), Protocol::OpenAiChat),
        |_| Some("secret".into()),
    )
    .unwrap();
    assert_eq!(
        provider
            .complete(&plan("").batches[0])
            .await
            .err()
            .unwrap()
            .code,
        ProviderError::Protocol
    );
}
#[tokio::test]
async fn error_bodies_redirects_and_oversized_known_or_streamed_envelopes_never_leak() {
    for status in [400, 401, 403, 302, 429, 503] {
        let mut reply = Reply::json(json!({"secret":"sensitive-server-message"}));
        reply.status = status;
        reply
            .headers
            .push(("Location".into(), "http://169.254.169.254/private".into()));
        let server = Server::start(vec![reply]);
        let provider = HttpProvider::new(
            config(server.endpoint.clone(), Protocol::OpenAiChat),
            |_| Some("secret".into()),
        )
        .unwrap();
        let error = provider.complete(&plan("").batches[0]).await.err().unwrap();
        assert!(
            !error.to_string().contains("sensitive") && !format!("{error:?}").contains("169.254")
        );
        if status == 429 {
            assert!(!error.retryable())
        }
        if status == 302 {
            assert_eq!(error.code, ProviderError::Rejected);
        }
    }
    for chunked in [false, true] {
        let mut reply = Reply::json(json!({}));
        reply.body = vec![b' '; 256 * 1024 + 1];
        reply.chunked = chunked;
        let server = Server::start(vec![reply]);
        let provider = HttpProvider::new(
            config(server.endpoint.clone(), Protocol::OpenAiChat),
            |_| Some("secret".into()),
        )
        .unwrap();
        assert_eq!(
            provider
                .complete(&plan("").batches[0])
                .await
                .err()
                .unwrap()
                .code,
            ProviderError::OutputLimit
        );
    }
}
#[tokio::test]
async fn retry_after_is_honored_within_one_deadline_and_no_hidden_client_retry() {
    let mut first = Reply::json(json!({}));
    first.status = 503;
    first.headers.push(("Retry-After".into(), "0".into()));
    let server = Server::start(vec![first, Reply::json(envelope(Protocol::OpenAiChat))]);
    let provider = HttpProvider::new(
        config(server.endpoint.clone(), Protocol::OpenAiChat),
        |_| Some("secret".into()),
    )
    .unwrap();
    let p = plan("project: EAST;");
    let mut budget = Budget::new(30000).unwrap();
    let out = run::preview(
        &p,
        &Policy::new(&[], false).unwrap(),
        &provider,
        &mut budget,
        &Cancellation::default(),
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    assert_eq!(out.attempts.len(), 2);
    assert_eq!(out.suggestions.len(), 1);
    server.request();
    server.request();
    assert_eq!(budget.spent(), p.batches[0].reservation_tokens() + 120);
    let mut first = Reply::json(json!({}));
    first.status = 503;
    first.headers.push(("Retry-After".into(), "60".into()));
    let server = Server::start(vec![first]);
    let provider = HttpProvider::new(
        config(server.endpoint.clone(), Protocol::OpenAiChat),
        |_| Some("secret".into()),
    )
    .unwrap();
    let mut budget = Budget::new(30000).unwrap();
    let out = run::preview(
        &p,
        &Policy::new(&[], false).unwrap(),
        &provider,
        &mut budget,
        &Cancellation::default(),
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    assert_eq!(out.attempts.len(), 1);
    assert!(out.timed_out);
    assert_eq!(budget.spent(), p.batches[0].reservation_tokens());
}
#[tokio::test]
async fn cancellation_after_actual_request_preserves_unknown_charge_and_does_not_retry() {
    let mut reply = Reply::json(json!({}));
    reply.hang = true;
    let server = Server::start(vec![reply]);
    let provider = HttpProvider::new(
        config(server.endpoint.clone(), Protocol::OpenAiChat),
        |_| Some("secret".into()),
    )
    .unwrap();
    let p = plan("project: EAST;");
    let policy = Policy::new(&[], false).unwrap();
    let mut budget = Budget::new(30000).unwrap();
    let cancel = Cancellation::default();
    let (out, ()) = {
        let execute = run::preview(
            &p,
            &policy,
            &provider,
            &mut budget,
            &cancel,
            Duration::from_secs(3),
        );
        let observe = async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                if server.requests.try_recv().is_ok() {
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "actual provider request did not arrive"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            cancel.cancel();
        };
        tokio::join!(execute, observe)
    };
    let out = out.unwrap();
    assert!(out.cancelled);
    assert_eq!(out.attempts.len(), 1);
    assert_eq!(budget.spent(), p.batches[0].reservation_tokens());
}

#[tokio::test]
async fn legacy_openai_token_field_and_explicit_json_modes_preserve_the_same_limit() {
    for format in [Format::JsonObject, Format::PromptJson] {
        let server = Server::start(vec![Reply::json(envelope(Protocol::OpenAiChat))]);
        let mut cfg = config(server.endpoint.clone(), Protocol::OpenAiChat);
        cfg.format = format;
        cfg.openai_token_field = lomcp_suggest::provider::OpenAiTokenField::MaxTokens;
        let provider = HttpProvider::new(cfg, |_| Some("secret".into())).unwrap();
        provider.complete(&plan("").batches[0]).await.unwrap();
        let (_, body) = server.request();
        assert_eq!(body["max_tokens"], 2048);
        assert!(body.get("max_completion_tokens").is_none());
        if format == Format::JsonObject {
            assert_eq!(body["response_format"]["type"], "json_object");
        } else {
            assert!(body.get("response_format").is_none());
        }
    }
}

#[tokio::test]
async fn refusals_and_reported_overages_keep_actual_usage_and_disable_application() {
    for overage in [false, true] {
        let mut body = envelope(Protocol::OpenAiChat);
        if overage {
            body["usage"] =
                json!({"prompt_tokens":100000,"completion_tokens":20,"total_tokens":100020});
        } else {
            body["choices"][0]["finish_reason"] = json!("content_filter");
        }
        let server = Server::start(vec![Reply::json(body)]);
        let provider = HttpProvider::new(
            config(server.endpoint.clone(), Protocol::OpenAiChat),
            |_| Some("secret".into()),
        )
        .unwrap();
        let p = plan("project: EAST;");
        let mut budget = Budget::new(8192).unwrap();
        let result = run::preview(
            &p,
            &Policy::new(&[], false).unwrap(),
            &provider,
            &mut budget,
            &Cancellation::default(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(result.attempts.len(), 1);
        assert!(result.suggestions.is_empty());
        assert!(result.attempts[0].usage.is_some());
        if overage {
            assert_eq!(budget.spent(), 100020);
            assert_eq!(budget.remaining(), 0);
            assert!(result.force_preview_only);
        } else {
            assert_eq!(budget.spent(), 120);
            assert_eq!(result.attempts[0].error, Some(ProviderError::Refusal));
        }
    }
}

#[tokio::test]
async fn runner_preserves_overage_receipts_from_a_provider_that_returns_success() {
    // Independently verify admission at the runner seam, even if an adapter
    // omits its own reservation check.
    struct UncheckedUsage(HttpProvider, lomcp_suggest::provider::Usage);
    impl Provider for UncheckedUsage {
        fn complete<'a>(
            &'a self,
            request: &'a lomcp_suggest::plan::CompletionRequest,
        ) -> lomcp_suggest::provider::CompletionFuture<'a> {
            Box::pin(async move {
                let mut completion = self.0.complete(request).await?;
                completion.usage = self.1;
                Ok(completion)
            })
        }
        fn protocol_name(&self) -> &'static str {
            "test-unchecked-usage"
        }
    }
    for usage in [
        lomcp_suggest::provider::Usage {
            input_tokens: 100000,
            output_tokens: 20,
        },
        lomcp_suggest::provider::Usage {
            input_tokens: 100,
            output_tokens: 2100,
        },
    ] {
        let server = Server::start(vec![Reply::json(envelope(Protocol::OpenAiChat))]);
        let provider = UncheckedUsage(
            HttpProvider::new(
                config(server.endpoint.clone(), Protocol::OpenAiChat),
                |_| Some("secret".into()),
            )
            .unwrap(),
            usage,
        );
        let mut budget = Budget::new(8192).unwrap();
        let result = run::preview(
            &plan("project: EAST;"),
            &Policy::new(&[], false).unwrap(),
            &provider,
            &mut budget,
            &Cancellation::default(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(budget.spent(), usage.total().unwrap());
        assert_eq!(
            budget.remaining(),
            8192u64.saturating_sub(usage.total().unwrap())
        );
        assert_eq!(result.attempts.len(), 1);
        assert_eq!(result.attempts[0].error, Some(ProviderError::Budget));
        assert_eq!(result.attempts[0].usage.unwrap(), usage);
        assert!(result.suggestions.is_empty() && result.force_preview_only);
    }
}
