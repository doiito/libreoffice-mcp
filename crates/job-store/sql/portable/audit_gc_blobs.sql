DELETE FROM llm_private_blobs WHERE NOT EXISTS
 (SELECT 1 FROM llm_private_sessions AS s WHERE s.job_id=llm_private_blobs.origin_job_id AND s.tenant=llm_private_blobs.tenant)
 AND NOT EXISTS (SELECT 1 FROM llm_private_refs AS r WHERE r.blob_id=llm_private_blobs.id AND r.tenant=llm_private_blobs.tenant)
 AND NOT EXISTS (SELECT 1 FROM llm_private_cache AS c WHERE c.blob_id=llm_private_blobs.id AND c.tenant=llm_private_blobs.tenant)
