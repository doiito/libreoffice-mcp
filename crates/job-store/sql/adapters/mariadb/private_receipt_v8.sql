-- Generated from crates/job-store/sql/schema/private_receipt_v8.sql
-- source_sha256=bc5936534716dd38a00c3a52d0e4feebe18392c6bdbc594dbc317d7cd64989f5
-- Reviewed physical adapter: ADR-0042. Do not edit by hand.
CREATE TABLE llm_private_blob_checks (
    blob_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(blob_id)<=30),
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(tenant)<=64),
    payload_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(CHAR_LENGTH(payload_digest)<=64),
    recorded_at DECIMAL(19,0) NOT NULL CHECK(recorded_at>=0 AND recorded_at<=9223372036854775807),
    PRIMARY KEY(blob_id,tenant),
    FOREIGN KEY(blob_id,tenant) REFERENCES llm_private_blobs(id,tenant)
) ENGINE=InnoDB;
