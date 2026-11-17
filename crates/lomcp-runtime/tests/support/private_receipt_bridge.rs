use super::*;

pub(super) fn inject_receipt_save_failure(connection: &rusqlite::Connection) {
    connection.execute_batch("CREATE TRIGGER fail_audit BEFORE INSERT ON llm_private_blob_checks BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
}

pub(super) fn single_call_id(connection: &rusqlite::Connection) -> String {
    connection
        .query_row("SELECT id FROM llm_calls", [], |row| row.get(0))
        .unwrap()
}

pub(super) fn call_ids(connection: &rusqlite::Connection) -> Vec<String> {
    let mut statement = connection
        .prepare("SELECT id FROM llm_calls ORDER BY attempt")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

pub(super) fn call_count(connection: &rusqlite::Connection) -> i64 {
    connection
        .query_row("SELECT count(*) FROM llm_calls", [], |row| row.get(0))
        .unwrap()
}

pub(super) fn call_count_for_job(
    connection: &rusqlite::Connection,
    job: &lomcp_job_store::JobId,
) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM llm_calls WHERE job_id=?",
            [job.as_str()],
            |row| row.get(0),
        )
        .unwrap()
}

pub(super) fn cache_count(connection: &rusqlite::Connection) -> i64 {
    connection
        .query_row("SELECT count(*) FROM llm_private_cache", [], |row| {
            row.get(0)
        })
        .unwrap()
}

pub(super) fn cache_ref_count(connection: &rusqlite::Connection) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM llm_private_refs WHERE ref_source='cache'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

pub(super) fn corrupt_old_network_evaluation(connection: &rusqlite::Connection) {
    connection
        .execute(
            "UPDATE llm_private_refs SET evaluation_body=zeroblob(length(evaluation_body)) WHERE ref_source='network'",
            [],
        )
        .unwrap();
}

pub(super) fn call_state(connection: &rusqlite::Connection) -> String {
    connection
        .query_row("SELECT state FROM llm_calls", [], |row| row.get(0))
        .unwrap()
}

pub(super) fn private_check_count(connection: &rusqlite::Connection) -> i64 {
    connection
        .query_row("SELECT count(*) FROM llm_private_blob_checks", [], |row| {
            row.get(0)
        })
        .unwrap()
}

pub(super) fn private_blob_state(connection: &rusqlite::Connection) -> String {
    connection
        .query_row("SELECT state FROM llm_private_blobs", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test]
async fn same_observed_http_receipt_is_settled_then_saved_without_network_replay_after_sql_failure()
{
    use lomcp_job_store::{
        AuditBodyState, AuditOutcome, AuditReceiptSource, PrivateAuditEvaluation,
        PrivateAuditPrompt, PrivateAuditReceipt, PrivateReceiptMetadata,
    };
    for protocol in [Protocol::OpenAiChat, Protocol::AnthropicMessages] {
        let f = Fixture::new();
        let reply = Reply::json(envelope(protocol));
        let raw = reply.body.clone();
        let server = Server::start(vec![reply]);
        let execution = f.request(provider(&server, protocol));
        let request = &execution.plan.batches[0];
        let prompt = request.audit_prompt().unwrap();
        let reserved = f
            .store
            .reserve_audited_suggestion_call(
                &execution.lease,
                execution.budget,
                SuggestionCallRequest {
                    execution_digest: Digest::of(b"actual observed HTTP bridge"),
                    request_digest: Digest::parse(request.identity_digest()).unwrap(),
                    batch: 0,
                    attempt: 1,
                    reserved_tokens: request.reservation_tokens(),
                },
                Default::default(),
                PrivateAuditPrompt::from_semantic_json(prompt.bytes_for_audit()).unwrap(),
            )
            .unwrap();
        let sent = f.store.mark_suggestion_sent(reserved).unwrap();
        let observed = execution.provider.complete_observed(request).await;
        let response = observed.result.unwrap();
        f.store
            .settle_suggestion_call(
                &sent,
                SuggestionUsage {
                    input_tokens: response.usage.input_tokens,
                    output_tokens: response.usage.output_tokens,
                },
            )
            .unwrap();
        assert_eq!(observed.receipt.raw_body_for_audit(), Some(raw.as_slice()));
        assert_eq!(
            observed.receipt.body_state(),
            lomcp_suggest::receipt::ReceiptBodyState::Complete
        );
        let receipt = PrivateAuditReceipt::new(
            Digest::parse(observed.receipt.request_digest()).unwrap(),
            PrivateReceiptMetadata {
                source: AuditReceiptSource::HttpJson,
                status: observed.receipt.response_status(),
                body_state: AuditBodyState::Complete,
                missing_reason: None,
                outcome: AuditOutcome::Success,
            },
            observed.receipt.raw_body_for_audit(),
            Some(response.content().as_bytes()),
        )
        .unwrap();
        let suggestions = execution
            .policy
            .evaluate_response(request, response.content())
            .unwrap();
        let evaluated = PrivateAuditEvaluation::from_json(
            &serde_json::to_vec(&serde_json::json!({"suggestions":suggestions})).unwrap(),
        )
        .unwrap();
        inject_receipt_save_failure(&f.db());
        assert!(
            f.store
                .persist_private_suggestion_receipt(&sent, &receipt, Some(&evaluated))
                .is_err()
        );
        assert_eq!(
            f.store
                .suggestion_budget(execution.lease.tenant(), execution.lease.id())
                .unwrap()
                .job_charged_tokens,
            120
        );
        f.db().execute_batch("DROP TRIGGER fail_audit").unwrap();
        f.store
            .persist_private_suggestion_receipt(&sent, &receipt, Some(&evaluated))
            .unwrap();
        let saved = f
            .store
            .private_suggestion_audit(execution.lease.tenant(), execution.lease.id(), sent.id())
            .unwrap();
        assert_eq!(saved.receipt.raw_for_audit(), Some(raw.as_slice()));
        assert_eq!(
            saved.evaluation.unwrap().json_for_audit(),
            evaluated.json_for_audit()
        );
        assert_eq!(server.requests.try_iter().count(), 1);
        f.finish().await;
    }
}
