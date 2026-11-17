SELECT blob_id,request_digest,ref_source,state,evaluation_body,stored_bytes,reserved_bytes
FROM llm_private_refs WHERE job_id=? AND tenant=? AND batch=? AND expires_at>?
