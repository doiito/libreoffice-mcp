SELECT COUNT(*) FROM llm_private_blobs
WHERE state = 'recorded' OR response_body IS NOT NULL OR decoded_body IS NOT NULL
