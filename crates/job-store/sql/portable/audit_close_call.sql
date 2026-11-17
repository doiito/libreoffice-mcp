UPDATE llm_private_blobs SET state='interrupted',outcome='interrupted',missing_reason='interrupted',
 reserved_bytes=0,updated_at=? WHERE call_id=? AND tenant=? AND state='reserved'
