-- Generated from crates/job-store/sql/schema/private_receipt_v8.sql
-- source_sha256=bc5936534716dd38a00c3a52d0e4feebe18392c6bdbc594dbc317d7cd64989f5
-- Reviewed physical adapter: ADR-0042. Do not edit by hand.
CREATE TABLE llm_private_blob_checks (
    blob_id TEXT COLLATE BINARY NOT NULL CHECK(length(blob_id)<=30 AND length(CAST(blob_id AS BLOB))<=120),
    tenant TEXT COLLATE BINARY NOT NULL CHECK(length(tenant)<=64 AND length(CAST(tenant AS BLOB))<=256),
    payload_digest TEXT COLLATE BINARY NOT NULL CHECK(length(payload_digest)<=64 AND length(CAST(payload_digest AS BLOB))<=256),
    recorded_at INTEGER NOT NULL CHECK(recorded_at>=0 AND recorded_at<=9223372036854775807),
    PRIMARY KEY(blob_id,tenant),
    FOREIGN KEY(blob_id,tenant) REFERENCES llm_private_blobs(id,tenant)
) STRICT;
