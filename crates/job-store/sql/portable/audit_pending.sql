SELECT COUNT(*) FROM (
 SELECT origin_job_id AS identity FROM llm_private_blobs WHERE origin_job_id=? AND tenant=? AND state='reserved'
 UNION ALL
 SELECT job_id AS identity FROM llm_private_claims WHERE job_id=? AND tenant=?
) AS private_pending
