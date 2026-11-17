UPDATE llm_jobs SET charged = ?,
    preview_only = CASE WHEN preview_only <> 0 OR ? > token_limit THEN 1 ELSE 0 END,
    updated_at = ? WHERE job_id = ?
