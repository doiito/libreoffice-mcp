SELECT request_digest,input_digest,state,expires_at FROM llm_private_fill_authorizations
WHERE job_id=? AND tenant=?
