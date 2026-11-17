INSERT INTO llm_private_blobs(id,tenant,origin_job_id,call_id,request_digest,prompt_digest,prompt_body,
 receipt_source,body_state,missing_reason,outcome,state,reserved_bytes,stored_bytes,created_at,updated_at)
SELECT ?,tenant,id,?,?,?,?,'http_json','missing','not_sent','reserved','reserved',?,?,?,?
FROM jobs WHERE id = ? AND tenant = ?
