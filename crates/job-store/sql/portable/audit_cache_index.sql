SELECT blob_id,created_at,expires_at FROM llm_private_cache
WHERE tenant=? AND cache_digest=? AND expires_at>?
