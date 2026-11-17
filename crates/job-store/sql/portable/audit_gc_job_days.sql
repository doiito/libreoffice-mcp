DELETE FROM llm_private_job_days WHERE EXISTS
 (SELECT 1 FROM llm_private_sessions AS s WHERE s.job_id=llm_private_job_days.job_id AND s.tenant=llm_private_job_days.tenant AND s.expires_at <= ?)
 AND NOT EXISTS (SELECT 1 FROM jobs AS j WHERE j.id=llm_private_job_days.job_id AND j.tenant=llm_private_job_days.tenant AND j.state IN ('queued','running'))
