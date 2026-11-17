-- Generated from crates/job-store/sql/schema/private_fill_v9.sql
-- source_sha256=379e9170690ecac98f2b7851eff904e4decb6fc63a25b0c9eeccc7a3d900933f
-- Reviewed physical adapter: ADR-0045. Do not edit by hand.
CREATE TABLE llm_private_fill_authorizations (
    job_id TEXT COLLATE BINARY NOT NULL CHECK(length(job_id)<=30 AND length(CAST(job_id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    preview_job_id TEXT COLLATE BINARY NOT NULL CHECK(length(preview_job_id)<=30 AND length(CAST(preview_job_id AS BLOB))<=120),
    execution_digest TEXT COLLATE BINARY NOT NULL CHECK(length(execution_digest)<=64 AND length(CAST(execution_digest AS BLOB))<=256),
    input_digest TEXT COLLATE BINARY NOT NULL CHECK(length(input_digest)<=64 AND length(CAST(input_digest AS BLOB))<=256),
    request_digest TEXT COLLATE BINARY NOT NULL CHECK(length(request_digest)<=64 AND length(CAST(request_digest AS BLOB))<=256),
    suggestion_digest TEXT COLLATE BINARY NOT NULL CHECK(length(suggestion_digest)<=64 AND length(CAST(suggestion_digest AS BLOB))<=256),
    values_digest TEXT COLLATE BINARY NOT NULL CHECK(length(values_digest)<=64 AND length(CAST(values_digest AS BLOB))<=256),
    policy_revision TEXT COLLATE BINARY NOT NULL CHECK(length(policy_revision)<=64 AND length(CAST(policy_revision AS BLOB))<=256),
    policy_digest TEXT COLLATE BINARY NOT NULL CHECK(length(policy_digest)<=64 AND length(CAST(policy_digest AS BLOB))<=256),
    component_digest TEXT COLLATE BINARY NOT NULL CHECK(length(component_digest)<=64 AND length(CAST(component_digest AS BLOB))<=256),
    prompt_version TEXT COLLATE BINARY NOT NULL CHECK(length(prompt_version)<=64 AND length(CAST(prompt_version AS BLOB))<=256),
    mode TEXT COLLATE BINARY NOT NULL CHECK(length(mode)<=16 AND length(CAST(mode AS BLOB))<=64),
    decision_body BLOB NOT NULL CHECK(length(decision_body)<=131072),
    stored_bytes INTEGER NOT NULL CHECK(stored_bytes>=0 AND stored_bytes<=9223372036854775807),
    state TEXT COLLATE BINARY NOT NULL CHECK(length(state)<=16 AND length(CAST(state AS BLOB))<=64),
    created_at INTEGER NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at INTEGER NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    consumed_at INTEGER CHECK(consumed_at>=0 AND consumed_at<=9223372036854775807),
    report_digest TEXT COLLATE BINARY CHECK(length(report_digest)<=64 AND length(CAST(report_digest AS BLOB))<=256),
    PRIMARY KEY(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant),
    FOREIGN KEY(preview_job_id,tenant) REFERENCES llm_private_sessions(job_id,tenant),
    CHECK(mode IN ( 'automatic' , 'confirmed' )),
    CHECK(state IN ( 'authorized' , 'consumed' )),
    CHECK(( state = 'authorized' AND consumed_at IS NULL AND report_digest IS NULL ) OR ( state = 'consumed' AND consumed_at IS NOT NULL AND report_digest IS NOT NULL )),
    CHECK(stored_bytes >= 4096 AND stored_bytes <= 135168),
    CHECK(expires_at > created_at),
    CHECK(consumed_at IS NULL OR ( consumed_at >= created_at AND consumed_at < expires_at ))
) STRICT;
CREATE INDEX private_fill_expiry ON llm_private_fill_authorizations(expires_at);
CREATE INDEX private_fill_preview ON llm_private_fill_authorizations(preview_job_id,tenant);
