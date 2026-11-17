SELECT j.state,j.operation,j.input_digest,s.execution_digest,s.expires_at,
       CASE WHEN EXISTS(SELECT 1 FROM llm_jobs AS l WHERE l.job_id=j.id AND l.preview_only=1)
              OR EXISTS(SELECT 1 FROM llm_calls AS c JOIN llm_days AS d ON d.tenant=c.tenant AND d.day=c.day
                        WHERE c.job_id=j.id AND d.over_budget=1)
            THEN 1 ELSE 0 END
FROM jobs AS j
JOIN llm_private_sessions AS s ON s.job_id=j.id AND s.tenant=j.tenant
WHERE j.id=? AND j.tenant=?
