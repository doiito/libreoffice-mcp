SELECT r.batch,r.blob_id,r.request_digest,r.ref_source,r.state,r.evaluation_body,
       r.stored_bytes,r.reserved_bytes,r.expires_at,b.origin_job_id,b.call_id
FROM llm_private_refs AS r
JOIN llm_private_blobs AS b ON b.id=r.blob_id AND b.tenant=r.tenant
WHERE r.job_id=? AND r.tenant=? AND r.expires_at>?
ORDER BY r.batch
