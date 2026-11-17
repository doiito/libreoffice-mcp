SELECT COUNT(*), COALESCE(SUM(CASE WHEN tenant = ? THEN 1 ELSE 0 END), 0)
FROM jobs WHERE state IN ('queued', 'running')
