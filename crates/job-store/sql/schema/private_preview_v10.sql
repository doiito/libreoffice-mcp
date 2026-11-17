-- SQL:1999 private durable suggestion admission; ADR-0047.
CREATE TABLE llm_private_preview_requests (
    job_id VARCHAR(30) NOT NULL,
    tenant VARCHAR(64) NOT NULL,
    input_digest VARCHAR(64) NOT NULL,
    request_digest VARCHAR(64) NOT NULL,
    request_body BINARY LARGE OBJECT(131072) NOT NULL,
    stored_bytes DECIMAL(19,0) NOT NULL,
    created_at DECIMAL(19,0) NOT NULL,
    expires_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant),
    CHECK(stored_bytes>=4096 AND stored_bytes<=135168),
    CHECK(expires_at>created_at)
);
