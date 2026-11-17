DELETE FROM llm_private_preview_requests WHERE expires_at<=?
 AND NOT EXISTS(SELECT 1 FROM jobs AS j WHERE j.id=llm_private_preview_requests.job_id
                AND j.tenant=llm_private_preview_requests.tenant AND j.state IN ('queued','running'))
