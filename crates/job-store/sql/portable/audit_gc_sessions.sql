DELETE FROM llm_private_sessions WHERE expires_at <= ?
 AND NOT EXISTS (SELECT 1 FROM jobs AS j WHERE j.id=llm_private_sessions.job_id AND j.tenant=llm_private_sessions.tenant AND j.state IN ('queued','running'))
 AND NOT EXISTS (SELECT 1 FROM llm_private_refs AS r WHERE r.job_id=llm_private_sessions.job_id AND r.tenant=llm_private_sessions.tenant)
 AND NOT EXISTS (SELECT 1 FROM llm_private_claims AS c WHERE c.job_id=llm_private_sessions.job_id AND c.tenant=llm_private_sessions.tenant)
 AND NOT EXISTS (SELECT 1 FROM llm_private_fill_authorizations AS f WHERE f.preview_job_id=llm_private_sessions.job_id AND f.tenant=llm_private_sessions.tenant)
