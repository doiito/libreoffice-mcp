SELECT input_digest,request_digest,request_body,expires_at
FROM llm_private_preview_requests WHERE job_id=? AND tenant=?
