DELETE FROM attempts WHERE job_id IN (SELECT id FROM jobs WHERE state='expired' AND finished_at <= ?
 AND NOT EXISTS(SELECT 1 FROM artifacts AS a WHERE a.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM dedupe AS d WHERE d.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM audit AS a WHERE a.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM storage_publications AS p WHERE p.job_id=jobs.id)
 AND NOT EXISTS(SELECT 1 FROM llm_private_sessions AS s WHERE s.job_id=jobs.id))
