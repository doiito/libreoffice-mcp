UPDATE llm_private_blobs SET response_body=?,decoded_body=?,receipt_source=?,body_state=?,missing_reason=?,
 response_status=?,outcome=?,stored_bytes=?,updated_at=?,state='recorded',reserved_bytes=0
WHERE id=? AND tenant=? AND state='reserved' AND reserved_bytes=?
