-- Generated from crates/job-store/sql/schema/private_preview_v10.sql
-- source_sha256=d77ac0c978a9373ad5c766caf725ddc2ec7df20c3523e781d58adcff4db24dfa
-- Reviewed physical adapter: ADR-0047. Do not edit by hand.
CREATE TABLE llm_private_preview_requests (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(job_id)<=30),
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(tenant)<=64),
    input_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(input_digest)<=64),
    request_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(request_digest)<=64),
    request_body MEDIUMBLOB NOT NULL CHECK(OCTET_LENGTH(request_body)<=131072),
    stored_bytes DECIMAL(19,0) NOT NULL CHECK(stored_bytes>=0 AND stored_bytes<=9223372036854775807),
    created_at DECIMAL(19,0) NOT NULL CHECK(created_at>=0 AND created_at<=9223372036854775807),
    expires_at DECIMAL(19,0) NOT NULL CHECK(expires_at>=0 AND expires_at<=9223372036854775807),
    PRIMARY KEY(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant),
    CHECK(stored_bytes >= 4096 AND stored_bytes <= 135168),
    CHECK(expires_at > created_at)
) ENGINE=InnoDB;
CREATE INDEX private_preview_expiry ON llm_private_preview_requests(expires_at);
