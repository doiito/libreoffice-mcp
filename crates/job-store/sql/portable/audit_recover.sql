UPDATE llm_private_blobs SET state='interrupted',outcome='interrupted',missing_reason='interrupted',reserved_bytes=0,updated_at=?
WHERE state='reserved' AND EXISTS (SELECT 1 FROM llm_calls AS c WHERE c.id=llm_private_blobs.call_id
 AND c.tenant=llm_private_blobs.tenant AND c.owner <> ?)
