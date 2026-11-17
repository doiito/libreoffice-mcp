DELETE FROM jobs WHERE state='expired' AND finished_at <= ?
 AND NOT EXISTS(SELECT 1 FROM artifacts AS a WHERE a.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM dedupe AS d WHERE d.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM audit AS a WHERE a.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM attempts AS a WHERE a.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM storage_publications AS p WHERE p.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM llm_private_sessions AS s WHERE s.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM llm_private_fill_authorizations AS f WHERE f.job_id=jobs.id OR f.preview_job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM llm_private_preview_requests AS r WHERE r.job_id=jobs.id)
