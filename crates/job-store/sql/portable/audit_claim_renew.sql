UPDATE llm_private_claims SET expires_at=? WHERE tenant=? AND job_id=? AND job_attempt=?
 AND lease_token=? AND owner=? AND expires_at>?
