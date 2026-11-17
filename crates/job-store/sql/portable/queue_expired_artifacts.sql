INSERT INTO artifact_deletions (id, tenant)
SELECT a.id, a.tenant FROM artifacts AS a WHERE a.expires_at <= ?
    AND NOT EXISTS (SELECT 1 FROM documents AS d WHERE d.artifact_id = a.id)
    AND NOT EXISTS (SELECT 1 FROM job_inputs AS i JOIN jobs AS j ON j.id = i.job_id
        WHERE i.artifact_id = a.id AND j.state IN ('queued', 'running'))
    AND NOT EXISTS (SELECT 1 FROM artifact_deletions AS d WHERE d.id = a.id)
