DELETE FROM llm_private_refs WHERE expires_at <= ? AND NOT EXISTS
 (SELECT 1 FROM jobs AS j WHERE j.id=llm_private_refs.job_id AND j.tenant=llm_private_refs.tenant AND j.state IN ('queued','running'))
