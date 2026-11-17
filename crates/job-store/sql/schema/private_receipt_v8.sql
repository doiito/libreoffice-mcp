-- SQL:1999 append-only logical source; ADR-0042.
CREATE TABLE llm_private_blob_checks (
    blob_id VARCHAR(30) NOT NULL,
    tenant VARCHAR(64) NOT NULL,
    payload_digest VARCHAR(64) NOT NULL,
    recorded_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(blob_id,tenant),
    FOREIGN KEY(blob_id,tenant) REFERENCES llm_private_blobs(id,tenant)
);
