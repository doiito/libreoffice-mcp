SELECT b.id,b.response_body,b.decoded_body,b.receipt_source,b.body_state,b.missing_reason,
 b.response_status,b.outcome,b.created_at,b.updated_at,k.payload_digest,c.batch,s.expires_at,k.recorded_at
FROM llm_private_blobs AS b
JOIN llm_private_sessions AS s ON s.job_id=b.origin_job_id AND s.tenant=b.tenant
JOIN llm_calls AS c ON c.id=b.call_id AND c.tenant=b.tenant AND c.job_id=b.origin_job_id AND c.request_digest=b.request_digest
LEFT JOIN llm_private_blob_checks AS k ON k.blob_id=b.id AND k.tenant=b.tenant
WHERE b.call_id=? AND b.tenant=? AND b.origin_job_id=? AND s.expires_at>?
