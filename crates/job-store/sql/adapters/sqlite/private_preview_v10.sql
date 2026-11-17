-- Generated from crates/job-store/sql/schema/private_preview_v10.sql
-- source_sha256=d77ac0c978a9373ad5c766caf725ddc2ec7df20c3523e781d58adcff4db24dfa
-- Reviewed physical adapter: ADR-0047. Do not edit by hand.
CREATE TABLE llm_private_preview_requests (
    job_id TEXT COLLATE BINARY NOT NULL CHECK(length(job_id)<=30 AND length(CAST(job_id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    input_digest TEXT COLLATE BINARY NOT NULL CHECK(length(input_digest)<=64 AND length(CAST(input_digest AS BLOB))<=256),
    request_digest TEXT COLLATE BINARY NOT NULL CHECK(length(request_digest)<=64 AND length(CAST(request_digest AS BLOB))<=256),
    request_body BLOB NOT NULL CHECK(length(request_body)<=131072),
    stored_bytes INTEGER NOT NULL CHECK(stored_bytes>=0 AND stored_bytes<=9223372036854775807),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at INTEGER NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    PRIMARY KEY(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant),
    CHECK(stored_bytes >= 4096 AND stored_bytes <= 135168),
    CHECK(expires_at > created_at)
) STRICT;
CREATE INDEX private_preview_expiry ON llm_private_preview_requests(expires_at);
