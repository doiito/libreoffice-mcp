SELECT preview_job_id,execution_digest,input_digest,request_digest,suggestion_digest,
       values_digest,policy_revision,policy_digest,component_digest,prompt_version,
       mode,decision_body,stored_bytes,state,expires_at
FROM llm_private_fill_authorizations WHERE job_id=? AND tenant=?
