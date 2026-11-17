SELECT COUNT(*) FROM llm_private_cache WHERE tenant=? AND cache_digest=? AND blob_id=? AND expires_at>?
