UPDATE llm_private_fill_authorizations SET state='consumed',consumed_at=?,report_digest=?
WHERE job_id=? AND tenant=? AND request_digest=? AND state='authorized' AND expires_at>?
