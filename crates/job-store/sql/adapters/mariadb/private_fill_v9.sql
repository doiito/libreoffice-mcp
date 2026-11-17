-- Generated from crates/job-store/sql/schema/private_fill_v9.sql
-- source_sha256=379e9170690ecac98f2b7851eff904e4decb6fc63a25b0c9eeccc7a3d900933f
-- Reviewed physical adapter: ADR-0045. Do not edit by hand.
CREATE TABLE llm_private_fill_authorizations (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(job_id)<=30),
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(tenant)<=64),
    preview_job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(preview_job_id)<=30),
    execution_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(execution_digest)<=64),
    input_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(input_digest)<=64),
    request_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(request_digest)<=64),
    suggestion_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(suggestion_digest)<=64),
    values_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(values_digest)<=64),
    policy_revision VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(policy_revision)<=64),
    policy_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(policy_digest)<=64),
    component_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(component_digest)<=64),
    prompt_version VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(prompt_version)<=64),
    mode VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(mode)<=16),
    decision_body MEDIUMBLOB NOT NULL CHECK(OCTET_LENGTH(decision_body)<=131072),
    stored_bytes DECIMAL(19,0) NOT NULL CHECK(stored_bytes>=0 AND stored_bytes<=9223372036854775807),
    state VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(state)<=16),
    created_at DECIMAL(19,0) NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at DECIMAL(19,0) NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    consumed_at DECIMAL(19,0) CHECK(consumed_at>=0 AND consumed_at<=9223372036854775807),
    report_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin CHECK(CHAR_LENGTH(report_digest)<=64),
    PRIMARY KEY(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant),
    FOREIGN KEY(preview_job_id,tenant) REFERENCES llm_private_sessions(job_id,tenant),
    CHECK(mode IN ( 'automatic' , 'confirmed' )),
    CHECK(state IN ( 'authorized' , 'consumed' )),
    CHECK(( state = 'authorized' AND consumed_at IS NULL AND report_digest IS NULL ) OR ( state = 'consumed' AND consumed_at IS NOT NULL AND report_digest IS NOT NULL )),
    CHECK(stored_bytes >= 4096 AND stored_bytes <= 135168),
    CHECK(expires_at > created_at),
    CHECK(consumed_at IS NULL OR ( consumed_at >= created_at AND consumed_at < expires_at ))
) ENGINE=InnoDB;
CREATE INDEX private_fill_expiry ON llm_private_fill_authorizations(expires_at);
CREATE INDEX private_fill_preview ON llm_private_fill_authorizations(preview_job_id,tenant);
