SELECT COALESCE(SUM(size), 0),
       COALESCE(SUM(CASE WHEN tenant = ? THEN size ELSE 0 END), 0)
FROM (
    SELECT tenant, size FROM cas_objects
    UNION ALL SELECT tenant, size FROM artifacts
    UNION ALL SELECT tenant, reserved_bytes AS size FROM jobs
        WHERE state IN ('queued', 'running')
    UNION ALL
    SELECT p.tenant,
        CASE WHEN p.size >= p.escrow_bytes THEN p.size ELSE p.escrow_bytes END
        - CASE WHEN p.kind = 'cas' THEN COALESCE(
            (SELECT c.size FROM cas_objects AS c
             WHERE c.tenant = p.tenant AND c.digest = p.digest), 0) ELSE 0 END AS size
    FROM storage_publications AS p LEFT JOIN jobs AS j ON j.id = p.job_id
    WHERE p.kind = 'cas' OR j.state NOT IN ('queued', 'running')
        OR j.lease_token <> p.lease_token
        OR (j.lease_token IS NULL AND p.lease_token IS NOT NULL)
        OR (j.lease_token IS NOT NULL AND p.lease_token IS NULL)
    UNION ALL
    SELECT f.tenant,
        CASE WHEN f.state = 'sealed' THEN f.marker_size
             WHEN f.marker_size > COALESCE(p.held_bytes, 0)
             THEN f.marker_size - COALESCE(p.held_bytes, 0) ELSE 0 END AS size
    FROM object_fences AS f
    LEFT JOIN (
        SELECT tenant, id,
            CASE WHEN size >= escrow_bytes THEN size ELSE escrow_bytes END AS held_bytes
        FROM storage_publications WHERE kind = 'artifact'
    ) AS p ON p.tenant = f.tenant AND p.id = f.id
    UNION ALL SELECT tenant, 4096 AS size FROM llm_calls
    UNION ALL SELECT tenant, 1024 AS size FROM llm_jobs
    UNION ALL SELECT tenant, 512 AS size FROM llm_days
    UNION ALL SELECT tenant, 512 AS size FROM llm_private_sessions
    UNION ALL SELECT tenant, stored_bytes+reserved_bytes AS size FROM llm_private_blobs
    UNION ALL SELECT tenant, stored_bytes+reserved_bytes AS size FROM llm_private_refs
    UNION ALL SELECT tenant, 128 AS size FROM llm_private_job_days
    UNION ALL SELECT tenant, 256 AS size FROM llm_private_cache
    UNION ALL SELECT tenant, 512 AS size FROM llm_private_claims
    UNION ALL SELECT tenant, stored_bytes AS size FROM llm_private_fill_authorizations
    UNION ALL SELECT tenant, stored_bytes AS size FROM llm_private_preview_requests
) AS charged_objects
