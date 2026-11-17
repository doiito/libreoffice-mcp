DELETE FROM llm_days WHERE day < ? AND updated_at <= ?
 AND NOT EXISTS(SELECT 1 FROM llm_calls AS c WHERE c.tenant=llm_days.tenant AND c.day=llm_days.day)
 AND NOT EXISTS(SELECT 1 FROM llm_private_job_days AS d WHERE d.tenant=llm_days.tenant AND d.day=llm_days.day)
