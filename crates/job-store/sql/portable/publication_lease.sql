SELECT p.digest, p.size, p.escrow_bytes, p.owner,
    CASE WHEN j.state = 'running' AND j.lease_token = p.lease_token
        AND j.lease_until > ? THEN 1 ELSE 0 END AS live,
    p.state
FROM storage_publications AS p LEFT JOIN jobs AS j ON j.id = p.job_id
WHERE p.kind = 'artifact' AND p.tenant = ? AND p.id = ?
