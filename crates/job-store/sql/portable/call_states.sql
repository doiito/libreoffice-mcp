SELECT COALESCE(SUM(CASE WHEN state IN ('reserved', 'sent') THEN 1 ELSE 0 END), 0),
       COALESCE(SUM(CASE WHEN state = 'unknown' THEN 1 ELSE 0 END), 0)
FROM llm_calls WHERE job_id = ?
