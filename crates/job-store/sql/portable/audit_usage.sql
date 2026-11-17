SELECT COALESCE(SUM(size),0),
 COALESCE(SUM(CASE WHEN tenant = ? THEN size ELSE 0 END),0),
 COALESCE(SUM(CASE WHEN tenant = ? AND job_id = ? THEN size ELSE 0 END),0),
 COUNT(*), COALESCE(SUM(CASE WHEN tenant = ? THEN 1 ELSE 0 END),0)
FROM (
 SELECT tenant,job_id,512 AS size FROM llm_private_sessions
 UNION ALL SELECT tenant,origin_job_id AS job_id,stored_bytes+reserved_bytes AS size FROM llm_private_blobs
 UNION ALL SELECT tenant,origin_job_id AS job_id,0 AS size FROM llm_private_blobs WHERE state='reserved'
 UNION ALL SELECT tenant,origin_job_id AS job_id,0 AS size FROM llm_private_blobs WHERE state='reserved'
 UNION ALL SELECT b.tenant,b.origin_job_id AS job_id,0 AS size FROM llm_private_blob_checks AS k
 JOIN llm_private_blobs AS b ON b.id=k.blob_id AND b.tenant=k.tenant
 UNION ALL SELECT tenant,job_id,stored_bytes+reserved_bytes AS size FROM llm_private_refs
 UNION ALL SELECT tenant,job_id,128 AS size FROM llm_private_job_days
 UNION ALL SELECT tenant,NULL AS job_id,256 AS size FROM llm_private_cache
 UNION ALL SELECT tenant,job_id,512 AS size FROM llm_private_claims
 UNION ALL SELECT tenant,job_id,stored_bytes AS size FROM llm_private_fill_authorizations
 UNION ALL SELECT tenant,job_id,stored_bytes AS size FROM llm_private_preview_requests
) AS private_charges
