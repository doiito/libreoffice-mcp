SELECT b.prompt_body,b.request_digest,b.prompt_digest,b.state,b.reserved_bytes,b.stored_bytes,b.response_body,b.decoded_body
FROM llm_private_blobs AS b
JOIN llm_private_sessions AS s ON s.job_id=b.origin_job_id AND s.tenant=b.tenant
JOIN llm_jobs AS j ON j.job_id=s.job_id AND j.tenant=s.tenant AND j.execution_digest=s.execution_digest
JOIN llm_calls AS c ON c.id=b.call_id AND c.tenant=b.tenant AND c.job_id=b.origin_job_id AND c.request_digest=b.request_digest
WHERE b.call_id = ? AND b.tenant = ? AND b.origin_job_id = ? AND s.expires_at > ?
