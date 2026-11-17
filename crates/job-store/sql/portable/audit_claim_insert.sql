INSERT INTO llm_private_claims(tenant,cache_digest,job_id,job_attempt,lease_token,owner,created_at,expires_at)
SELECT tenant,?,id,attempt,lease_token,owner,?,lease_until FROM jobs
WHERE tenant=? AND id=? AND attempt=? AND lease_token=? AND owner=? AND state='running' AND lease_until>?
