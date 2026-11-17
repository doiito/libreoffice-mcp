DELETE FROM llm_private_blob_checks WHERE EXISTS
 (SELECT 1 FROM llm_private_blobs AS b WHERE b.id=llm_private_blob_checks.blob_id AND b.tenant=llm_private_blob_checks.tenant
 AND NOT EXISTS (SELECT 1 FROM llm_private_sessions AS s WHERE s.job_id=b.origin_job_id AND s.tenant=b.tenant)
 AND NOT EXISTS (SELECT 1 FROM llm_private_refs AS r WHERE r.blob_id=b.id AND r.tenant=b.tenant)
 AND NOT EXISTS (SELECT 1 FROM llm_private_cache AS c WHERE c.blob_id=b.id AND c.tenant=b.tenant))
