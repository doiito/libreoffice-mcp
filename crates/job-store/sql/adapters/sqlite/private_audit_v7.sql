-- Generated from crates/job-store/sql/schema/private_audit_v7.sql
-- source_sha256=0aed7a7a65b3d75cde06d0359cbae08985f0bcfa25eec9f6c56f89f82f6464ec
-- Reviewed physical adapter: ADR-0040. Do not edit by hand.
CREATE TABLE llm_private_sessions (
    job_id TEXT COLLATE BINARY NOT NULL CHECK(length(job_id)<=30 AND length(CAST(job_id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    execution_digest TEXT COLLATE BINARY NOT NULL CHECK(length(execution_digest)<=64 AND length(CAST(execution_digest AS BLOB))<=256),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at INTEGER NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    PRIMARY KEY(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant),
    CHECK(expires_at > created_at)
) STRICT;
CREATE TABLE llm_private_blobs (
    id TEXT COLLATE BINARY NOT NULL CHECK(length(id)<=30 AND length(CAST(id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    origin_job_id TEXT COLLATE BINARY NOT NULL CHECK(length(origin_job_id)<=30 AND length(CAST(origin_job_id AS BLOB))<=120),
    call_id TEXT COLLATE BINARY NOT NULL CHECK(length(call_id)<=30 AND length(CAST(call_id AS BLOB))<=120),
    request_digest TEXT COLLATE BINARY NOT NULL CHECK(length(request_digest)<=64 AND length(CAST(request_digest AS BLOB))<=256),
    prompt_digest TEXT COLLATE BINARY NOT NULL CHECK(length(prompt_digest)<=64 AND length(CAST(prompt_digest AS BLOB))<=256),
    prompt_body BLOB NOT NULL CHECK(length(prompt_body)<=65536),
    response_body BLOB CHECK(length(response_body)<=262144),
    decoded_body BLOB CHECK(length(decoded_body)<=32768),
    receipt_source TEXT COLLATE BINARY NOT NULL CHECK(length(receipt_source)<=16 AND length(CAST(receipt_source AS BLOB))<=64),
    body_state TEXT COLLATE BINARY NOT NULL CHECK(length(body_state)<=16 AND length(CAST(body_state AS BLOB))<=64),
    missing_reason TEXT COLLATE BINARY CHECK(length(missing_reason)<=32 AND length(CAST(missing_reason AS BLOB))<=128),
    response_status INTEGER CHECK(response_status>=0 AND response_status<=2147483647),
    outcome TEXT COLLATE BINARY NOT NULL CHECK(length(outcome)<=32 AND length(CAST(outcome AS BLOB))<=128),
    state TEXT COLLATE BINARY NOT NULL CHECK(length(state)<=16 AND length(CAST(state AS BLOB))<=64),
    reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes>=0 AND reserved_bytes<=9223372036854775807),
    stored_bytes INTEGER NOT NULL CHECK(stored_bytes>=0 AND stored_bytes<=9223372036854775807),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    updated_at INTEGER NOT NULL CHECK(updated_at>=0 AND updated_at<=9223372036854775807),
    PRIMARY KEY(id,tenant),
    UNIQUE(call_id,tenant),
    CHECK(receipt_source IN ( 'http_json' , 'unobserved' )),
    CHECK(body_state IN ( 'missing' , 'complete' , 'truncated' , 'incomplete' )),
    CHECK(missing_reason IS NULL OR missing_reason IN ( 'adapter_unobserved' , 'not_sent' , 'no_response' , 'http_status' , 'error_envelope' , 'content_type' , 'declared_length' , 'interrupted' )),
    CHECK(( body_state = 'missing' AND response_body IS NULL AND missing_reason IS NOT NULL ) OR ( body_state <> 'missing' AND response_body IS NOT NULL AND missing_reason IS NULL )),
    CHECK(receipt_source = 'http_json' OR ( response_status IS NULL AND body_state = 'missing' )),
    CHECK(body_state = 'missing' OR ( receipt_source = 'http_json' AND response_status IS NOT NULL AND response_status = 200 )),
    CHECK(response_status IS NULL OR ( response_status >= 100 AND response_status <= 599 )),
    CHECK(state IN ( 'reserved' , 'recorded' , 'interrupted' )),
    CHECK(outcome IN ( 'reserved' , 'success' , 'configuration' , 'authentication' , 'rate_limited' , 'unavailable' , 'transport' , 'timeout' , 'rejected' , 'refusal' , 'truncated' , 'protocol' , 'output_limit' , 'budget' , 'cancelled' , 'interrupted' )),
    CHECK(( state = 'reserved' AND outcome = 'reserved' ) OR ( state <> 'reserved' AND outcome <> 'reserved' )),
    CHECK(( state = 'reserved' AND reserved_bytes > 0 AND response_body IS NULL AND decoded_body IS NULL AND response_status IS NULL AND body_state = 'missing' AND missing_reason = 'not_sent' ) OR ( state <> 'reserved' AND reserved_bytes = 0 )),
    CHECK(reserved_bytes <= 1048576 AND stored_bytes <= 1048576),
    CHECK(updated_at >= created_at)
) STRICT;
CREATE TABLE llm_private_refs (
    job_id TEXT COLLATE BINARY NOT NULL CHECK(length(job_id)<=30 AND length(CAST(job_id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    batch INTEGER NOT NULL CHECK(batch>=0 AND batch<=2147483647),
    blob_id TEXT COLLATE BINARY NOT NULL CHECK(length(blob_id)<=30 AND length(CAST(blob_id AS BLOB))<=120),
    request_digest TEXT COLLATE BINARY NOT NULL CHECK(length(request_digest)<=64 AND length(CAST(request_digest AS BLOB))<=256),
    ref_source TEXT COLLATE BINARY NOT NULL CHECK(length(ref_source)<=16 AND length(CAST(ref_source AS BLOB))<=64),
    state TEXT COLLATE BINARY NOT NULL CHECK(length(state)<=16 AND length(CAST(state AS BLOB))<=64),
    evaluation_body BLOB CHECK(length(evaluation_body)<=131072),
    reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes>=0 AND reserved_bytes<=9223372036854775807),
    stored_bytes INTEGER NOT NULL CHECK(stored_bytes>=0 AND stored_bytes<=9223372036854775807),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at INTEGER NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    PRIMARY KEY(job_id,tenant,batch),
    FOREIGN KEY(job_id,tenant) REFERENCES llm_private_sessions(job_id,tenant),
    FOREIGN KEY(blob_id,tenant) REFERENCES llm_private_blobs(id,tenant),
    CHECK(batch >= 0 AND batch <= 63),
    CHECK(ref_source IN ( 'network' , 'cache' )),
    CHECK(state IN ( 'pending' , 'complete' , 'failed' )),
    CHECK(( state = 'complete' AND evaluation_body IS NOT NULL ) OR ( state <> 'complete' AND evaluation_body IS NULL )),
    CHECK(( state = 'pending' AND reserved_bytes > 0 ) OR ( state <> 'pending' AND reserved_bytes = 0 )),
    CHECK(reserved_bytes <= 1048576 AND stored_bytes <= 1048576),
    CHECK(expires_at > created_at)
) STRICT;
CREATE TABLE llm_private_job_days (
    job_id TEXT COLLATE BINARY NOT NULL CHECK(length(job_id)<=30 AND length(CAST(job_id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    day INTEGER NOT NULL CHECK(day>=0 AND day<=9223372036854775807),
    PRIMARY KEY(job_id,tenant,day),
    FOREIGN KEY(job_id,tenant) REFERENCES llm_private_sessions(job_id,tenant),
    FOREIGN KEY(tenant,day) REFERENCES llm_days(tenant,day)
) STRICT;
CREATE TABLE llm_private_cache (
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    cache_digest TEXT COLLATE BINARY NOT NULL CHECK(length(cache_digest)<=64 AND length(CAST(cache_digest AS BLOB))<=256),
    blob_id TEXT COLLATE BINARY NOT NULL CHECK(length(blob_id)<=30 AND length(CAST(blob_id AS BLOB))<=120),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at INTEGER NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    PRIMARY KEY(tenant,cache_digest),
    FOREIGN KEY(blob_id,tenant) REFERENCES llm_private_blobs(id,tenant),
    CHECK(expires_at > created_at)
) STRICT;
CREATE TABLE llm_private_claims (
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    cache_digest TEXT COLLATE BINARY NOT NULL CHECK(length(cache_digest)<=64 AND length(CAST(cache_digest AS BLOB))<=256),
    job_id TEXT COLLATE BINARY NOT NULL CHECK(length(job_id)<=30 AND length(CAST(job_id AS BLOB))<=120),
    job_attempt INTEGER NOT NULL CHECK(job_attempt>=0 AND job_attempt<=2147483647),
    lease_token TEXT COLLATE BINARY NOT NULL CHECK(length(lease_token)<=128 AND length(CAST(lease_token AS BLOB))<=512),
    owner TEXT COLLATE BINARY NOT NULL CHECK(length(owner)<=64 AND length(CAST(owner AS BLOB))<=256),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at INTEGER NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    PRIMARY KEY(tenant,cache_digest),
    FOREIGN KEY(job_id,tenant) REFERENCES llm_private_sessions(job_id,tenant),
    FOREIGN KEY(job_id,job_attempt,lease_token) REFERENCES attempts(job_id,attempt,token),
    CHECK(job_attempt >= 1 AND job_attempt <= 2),
    CHECK(expires_at > created_at)
) STRICT;
CREATE INDEX private_session_expiry ON llm_private_sessions(expires_at);
CREATE INDEX private_blob_tenant ON llm_private_blobs(tenant);
CREATE INDEX private_ref_blob ON llm_private_refs(blob_id,tenant);
CREATE INDEX private_ref_expiry ON llm_private_refs(expires_at);
CREATE INDEX private_day_identity ON llm_private_job_days(tenant,day);
CREATE INDEX private_cache_expiry ON llm_private_cache(expires_at);
CREATE INDEX private_cache_blob ON llm_private_cache(blob_id,tenant);
CREATE INDEX private_claim_expiry ON llm_private_claims(expires_at);
