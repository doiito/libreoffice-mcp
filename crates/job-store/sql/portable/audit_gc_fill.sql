DELETE FROM llm_private_fill_authorizations WHERE expires_at<=?
 AND NOT EXISTS(SELECT 1 FROM jobs AS j WHERE j.id=llm_private_fill_authorizations.job_id
                AND j.tenant=llm_private_fill_authorizations.tenant AND j.state IN ('queued','running'))
