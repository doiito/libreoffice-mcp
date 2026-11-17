mod common;
use common::*;
use lomcp_suggest::{
    provider::{FakeProvider, HttpProvider, Protocol, Provider, ProviderError, Usage},
    receipt::{
        MAX_AUDIT_PROMPT_BYTES, MAX_RECEIPT_BODY_BYTES, MissingReceiptReason, ReceiptBodyState,
        ReceiptSource,
    },
};
use serde_json::json;

fn http(server: &Server, protocol: Protocol) -> HttpProvider {
    HttpProvider::new(config(server.endpoint.clone(), protocol), |_| {
        Some("synthetic-private-api-key".into())
    })
    .unwrap()
}

#[tokio::test]
async fn one_http_request_preserves_exact_envelope_and_same_redacted_prompt_for_both_protocols() {
    for protocol in [Protocol::OpenAiChat, Protocol::AnthropicMessages] {
        let mut valid = envelope(protocol);
        valid["error"] = serde_json::Value::Null;
        let mut reply = Reply::json(valid.clone());
        reply.body =
            format!("\n {} \n", serde_json::to_string_pretty(&valid).unwrap()).into_bytes();
        let expected = reply.body.clone();
        let server = Server::start(vec![reply]);
        let provider = http(&server, protocol);
        let plan = plan("project: EAST; contact@example.com; 13800138000");
        let request = &plan.batches[0];
        let prompt = request.audit_prompt().unwrap();
        let observation = provider.complete_observed(request).await;
        let completion = observation.result.unwrap();
        assert_eq!(provider.receipt_source(), ReceiptSource::HttpJson);
        assert_eq!(completion.content(), content());
        assert_eq!(completion.usage.total().unwrap(), 120);
        assert_eq!(observation.receipt.source(), ReceiptSource::HttpJson);
        assert_eq!(observation.receipt.response_status(), Some(200));
        assert_eq!(observation.receipt.body_state(), ReceiptBodyState::Complete);
        assert_eq!(
            observation.receipt.raw_body_for_audit(),
            Some(expected.as_slice())
        );
        assert_eq!(
            observation.receipt.retained_body_sha256(),
            Some(docx_template::sha256(&expected))
        );
        assert_eq!(
            observation.receipt.request_digest(),
            prompt.request_digest()
        );
        assert_eq!(
            observation.receipt.request_digest(),
            request.identity_digest()
        );
        let (_, wire) = server.request();
        let audit: serde_json::Value = serde_json::from_slice(prompt.bytes_for_audit()).unwrap();
        if protocol == Protocol::OpenAiChat {
            assert_eq!(audit["system"], wire["messages"][0]["content"]);
            assert_eq!(audit["user"], wire["messages"][1]["content"]);
            assert_eq!(
                audit["response_schema"],
                wire["response_format"]["json_schema"]["schema"]
            );
        } else {
            assert_eq!(audit["system"], wire["system"]);
            assert_eq!(audit["user"], wire["messages"][0]["content"]);
            assert_eq!(
                audit["response_schema"],
                wire["output_config"]["format"]["schema"]
            );
        }
        let private = std::str::from_utf8(prompt.bytes_for_audit()).unwrap();
        for forbidden in [
            "contact@example.com",
            "13800138000",
            "synthetic-private-api-key",
            "api_key_env",
        ] {
            assert!(!private.contains(forbidden));
        }
        assert!(private.contains("LOMCP_REDACTED"));
        assert!(
            server.requests.try_recv().is_err(),
            "observation must not pay for a second request"
        );
    }
}

#[test]
fn semantic_prompt_is_versioned_bounded_and_changes_with_request_identity() {
    let a = plan("project: EAST;");
    let b = plan("project: WEST;");
    let a = a.batches[0].audit_prompt().unwrap();
    let b = b.batches[0].audit_prompt().unwrap();
    assert_ne!(a.request_digest(), b.request_digest());
    assert_ne!(a.sha256(), b.sha256());
    assert_eq!(a.sha256(), docx_template::sha256(a.bytes_for_audit()));
    assert!(a.bytes_for_audit().len() <= MAX_AUDIT_PROMPT_BYTES);
    let value: serde_json::Value = serde_json::from_slice(a.bytes_for_audit()).unwrap();
    assert_eq!(value["schema"], "suggestion-audit-prompt/v1");
    assert_eq!(value["prompt_version"], "1.0.0");
    for field in ["headers", "endpoint", "api_key", "authorization"] {
        assert!(value.get(field).is_none());
    }
}

#[tokio::test]
async fn http_error_bodies_and_untrusted_mime_are_never_retained() {
    for status in [400, 401, 403, 302, 429, 503] {
        let mut reply = Reply::json(
            json!({"secret":"synthetic-private-api-key","echo":"private-error-document"}),
        );
        reply.status = status;
        let server = Server::start(vec![reply]);
        let result = http(&server, Protocol::OpenAiChat)
            .complete_observed(&plan("").batches[0])
            .await;
        let failure = result.result.err().unwrap();
        assert_eq!(result.receipt.response_status(), Some(status));
        assert_eq!(
            result.receipt.missing_reason(),
            Some(MissingReceiptReason::HttpStatus)
        );
        assert_eq!(result.receipt.body_state(), ReceiptBodyState::Missing);
        assert!(result.receipt.raw_body_for_audit().is_none());
        assert!(result.receipt.retained_body_sha256().is_none());
        assert!(!format!("{failure:?}").contains("private"));
    }
    let mut reply = Reply::json(json!({"echo":"private-error-document"}));
    reply
        .headers
        .push(("Content-Type".into(), "text/html".into()));
    let server = Server::start(vec![reply]);
    let result = http(&server, Protocol::OpenAiChat)
        .complete_observed(&plan("").batches[0])
        .await;
    assert_eq!(result.result.err().unwrap().code, ProviderError::Protocol);
    assert_eq!(
        result.receipt.missing_reason(),
        Some(MissingReceiptReason::ContentType)
    );
    assert!(result.receipt.raw_body_for_audit().is_none());
}

#[tokio::test]
async fn exact_limit_is_complete_and_overflow_is_missing_or_an_explicit_bounded_prefix() {
    for chunked in [false, true] {
        for oversized in [false, true] {
            let mut reply = Reply::json(envelope(Protocol::OpenAiChat));
            reply
                .body
                .resize(MAX_RECEIPT_BODY_BYTES + usize::from(oversized), b' ');
            reply.chunked = chunked;
            let expected = reply.body.clone();
            let server = Server::start(vec![reply]);
            let result = http(&server, Protocol::OpenAiChat)
                .complete_observed(&plan("").batches[0])
                .await;
            if !oversized {
                assert!(result.result.is_ok());
                assert_eq!(result.receipt.body_state(), ReceiptBodyState::Complete);
                assert_eq!(
                    result.receipt.raw_body_for_audit(),
                    Some(expected.as_slice())
                );
            } else {
                assert_eq!(
                    result.result.err().unwrap().code,
                    ProviderError::OutputLimit
                );
                if chunked {
                    assert_eq!(result.receipt.body_state(), ReceiptBodyState::Truncated);
                    assert_eq!(
                        result.receipt.raw_body_for_audit(),
                        Some(&expected[..MAX_RECEIPT_BODY_BYTES])
                    );
                } else {
                    assert_eq!(
                        result.receipt.missing_reason(),
                        Some(MissingReceiptReason::DeclaredLength)
                    );
                    assert!(result.receipt.raw_body_for_audit().is_none());
                }
            }
        }
    }
}

#[tokio::test]
async fn recognized_error_envelope_with_success_status_discards_body_without_losing_usage() {
    for protocol in [Protocol::OpenAiChat, Protocol::AnthropicMessages] {
        for typed in [false, true] {
            let mut body = json!({"usage":envelope(protocol)["usage"]});
            if typed {
                body["type"] = json!("error");
                body["message"] = json!("synthetic-private-api-key");
            } else {
                body["error"] = json!({"message":"synthetic-private-api-key"});
            }
            let server = Server::start(vec![Reply::json(body)]);
            let result = http(&server, protocol)
                .complete_observed(&plan("").batches[0])
                .await;
            let failure = result.result.err().unwrap();
            assert_eq!(failure.code, ProviderError::Protocol);
            assert_eq!(failure.observed_usage.unwrap().total().unwrap(), 120);
            assert!(!failure.retryable());
            assert!(
                result.receipt.raw_body_for_audit().is_none(),
                "recognized API error bodies must not enter restricted model receipts either"
            );
            assert_eq!(result.receipt.body_state(), ReceiptBodyState::Missing);
            assert_eq!(
                result.receipt.missing_reason(),
                Some(MissingReceiptReason::ErrorEnvelope)
            );
        }
    }
}

#[tokio::test]
async fn interrupted_response_is_a_prefix_and_never_a_complete_receipt() {
    let mut reply = Reply::json(envelope(Protocol::OpenAiChat));
    let expected = reply.body[..10].to_vec();
    reply.truncate_body_after = Some(10);
    let server = Server::start(vec![reply]);
    let result = http(&server, Protocol::OpenAiChat)
        .complete_observed(&plan("").batches[0])
        .await;
    assert_eq!(result.result.err().unwrap().code, ProviderError::Transport);
    assert_eq!(result.receipt.body_state(), ReceiptBodyState::Incomplete);
    assert_eq!(
        result.receipt.raw_body_for_audit(),
        Some(expected.as_slice())
    );
    assert_eq!(
        result.receipt.retained_body_sha256(),
        Some(docx_template::sha256(&expected))
    );
}

#[tokio::test]
async fn refusal_invalid_usage_and_known_over_budget_outcomes_keep_independent_raw_receipts() {
    for kind in ["refusal", "usage", "budget"] {
        let mut body = envelope(Protocol::OpenAiChat);
        match kind {
            "refusal" => body["choices"][0]["message"]["refusal"] = json!("private-model-refusal"),
            "usage" => body["usage"]["total_tokens"] = json!(121),
            _ => {
                body["usage"] =
                    json!({"prompt_tokens":100,"completion_tokens":3000,"total_tokens":3100})
            }
        }
        let expected = serde_json::to_vec(&body).unwrap();
        let server = Server::start(vec![Reply::json(body)]);
        let result = http(&server, Protocol::OpenAiChat)
            .complete_observed(&plan("").batches[0])
            .await;
        let failure = result.result.err().unwrap();
        assert!(!failure.retryable());
        assert_eq!(result.receipt.body_state(), ReceiptBodyState::Complete);
        assert_eq!(
            result.receipt.raw_body_for_audit(),
            Some(expected.as_slice())
        );
        if kind == "usage" {
            assert_eq!(failure.code, ProviderError::Protocol);
            assert!(failure.observed_usage.is_none());
        } else {
            assert!(failure.observed_usage.is_some());
            assert_eq!(
                failure.observed_usage.unwrap().total().unwrap(),
                if kind == "budget" { 3100 } else { 120 }
            );
        }
    }
}

#[tokio::test]
async fn unobserved_adapters_preserve_one_original_call_without_fabricating_an_envelope() {
    let provider = FakeProvider::new(vec![Ok((
        content(),
        Usage {
            input_tokens: 100,
            output_tokens: 20,
        },
    ))])
    .unwrap();
    // Fake uses the same explicit default as any existing custom adapter.
    assert_eq!(provider.receipt_source(), ReceiptSource::Unobserved);
    let result = provider.complete_observed(&plan("").batches[0]).await;
    assert_eq!(result.result.unwrap().usage.total().unwrap(), 120);
    assert_eq!(provider.calls(), 1);
    assert_eq!(
        result.receipt.missing_reason(),
        Some(MissingReceiptReason::AdapterUnobserved)
    );
    assert_eq!(result.receipt.source(), ReceiptSource::Unobserved);
    assert!(result.receipt.raw_body_for_audit().is_none());
    assert_eq!(result.receipt.response_status(), None);
}

#[tokio::test]
async fn timeout_before_headers_is_explicitly_missing_and_never_records_error_text() {
    let mut reply = Reply::json(envelope(Protocol::OpenAiChat));
    reply.hang = true;
    let server = Server::start(vec![reply]);
    let mut settings = config(server.endpoint.clone(), Protocol::OpenAiChat);
    settings.timeout_secs = 1;
    let provider = HttpProvider::new(settings, |_| Some("private-key".into())).unwrap();
    let result = provider.complete_observed(&plan("").batches[0]).await;
    assert_eq!(result.result.err().unwrap().code, ProviderError::Timeout);
    assert_eq!(
        result.receipt.missing_reason(),
        Some(MissingReceiptReason::NoResponse)
    );
    assert_eq!(result.receipt.body_state(), ReceiptBodyState::Missing);
    assert!(result.receipt.raw_body_for_audit().is_none());
    assert_eq!(result.receipt.response_status(), None);
}
