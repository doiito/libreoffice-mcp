DELETE FROM llm_private_claims WHERE expires_at <= ? OR NOT EXISTS
 (SELECT 1 FROM jobs AS j WHERE j.id=llm_private_claims.job_id AND j.tenant=llm_private_claims.tenant
 AND j.state='running' AND j.attempt=llm_private_claims.job_attempt
 AND j.lease_token=llm_private_claims.lease_token AND j.owner=llm_private_claims.owner)
