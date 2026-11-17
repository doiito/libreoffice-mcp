INSERT INTO llm_private_sessions(job_id,tenant,execution_digest,created_at,expires_at)
SELECT id,tenant,?,?,? FROM jobs WHERE id = ? AND tenant = ?
