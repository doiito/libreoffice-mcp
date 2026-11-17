-- Isolated test projections of the columns used by the production SQL.
-- This is not the application's full schema or a backend migration.
CREATE TABLE store_config (singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton=1));
INSERT INTO store_config VALUES (1);
CREATE TABLE jobs (
    id CHARACTER VARYING(64) NOT NULL PRIMARY KEY,
    tenant CHARACTER VARYING(128) NOT NULL,
    state CHARACTER VARYING(32) NOT NULL,
    attempt BIGINT NOT NULL DEFAULT 0,
    owner CHARACTER VARYING(64) NOT NULL DEFAULT 'owner',
    reserved_bytes BIGINT NOT NULL DEFAULT 0,
    lease_token CHARACTER VARYING(64), lease_until BIGINT, finished_at BIGINT NOT NULL DEFAULT 0
    ,operation CHARACTER VARYING(32) NOT NULL DEFAULT 'fill'
    ,input_digest CHARACTER VARYING(64) NOT NULL DEFAULT 'iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii'
);
CREATE TABLE object_fences (
    id CHARACTER VARYING(64) NOT NULL,
    tenant CHARACTER VARYING(128) NOT NULL,
    state CHARACTER VARYING(32) NOT NULL DEFAULT 'sealed', marker_size BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant,id)
);
CREATE TABLE llm_calls (
    id CHARACTER VARYING(64) NOT NULL PRIMARY KEY,
    job_id CHARACTER VARYING(64) NOT NULL,
    tenant CHARACTER VARYING(128) NOT NULL,
    state CHARACTER VARYING(32) NOT NULL, day BIGINT NOT NULL DEFAULT 1,
    owner CHARACTER VARYING(64) NOT NULL DEFAULT 'owner', request_digest CHARACTER VARYING(64) NOT NULL DEFAULT '',
    batch INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE llm_jobs (
    job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY,
    charged BIGINT NOT NULL,
    token_limit BIGINT NOT NULL,
    preview_only INTEGER NOT NULL CHECK (preview_only IN (0,1)),
    updated_at BIGINT NOT NULL,
    tenant CHARACTER VARYING(128) NOT NULL DEFAULT 'A', execution_digest CHARACTER VARYING(64) NOT NULL DEFAULT ''
);
CREATE TABLE llm_days (
    tenant CHARACTER VARYING(128) NOT NULL,
    day BIGINT NOT NULL,
    charged BIGINT NOT NULL,
    token_limit BIGINT NOT NULL,
    over_budget INTEGER NOT NULL CHECK (over_budget IN (0,1)),
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (tenant,day)
);
CREATE TABLE cas_objects (
    tenant CHARACTER VARYING(128) NOT NULL, digest CHARACTER VARYING(64) NOT NULL,
    size BIGINT NOT NULL CHECK (size>=0), created_at BIGINT NOT NULL,
    PRIMARY KEY (tenant,digest)
);
CREATE TABLE template_aliases (
    tenant CHARACTER VARYING(128) NOT NULL, alias CHARACTER VARYING(128) NOT NULL,
    digest CHARACTER VARYING(64) NOT NULL, updated_at BIGINT NOT NULL,
    PRIMARY KEY (tenant,alias), FOREIGN KEY (tenant,digest) REFERENCES cas_objects(tenant,digest)
);
CREATE TABLE artifacts (
    id CHARACTER VARYING(64) NOT NULL PRIMARY KEY, tenant CHARACTER VARYING(128) NOT NULL,
    job_id CHARACTER VARYING(64),
    size BIGINT NOT NULL DEFAULT 0, expires_at BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE storage_publications (
    kind CHARACTER VARYING(32) NOT NULL, id CHARACTER VARYING(64) NOT NULL,
    tenant CHARACTER VARYING(128) NOT NULL, digest CHARACTER VARYING(64) NOT NULL,
    size BIGINT NOT NULL, escrow_bytes BIGINT NOT NULL DEFAULT 0,
    job_id CHARACTER VARYING(64), lease_token CHARACTER VARYING(64),
    owner CHARACTER VARYING(64) NOT NULL DEFAULT 'owner',
    state CHARACTER VARYING(32) NOT NULL DEFAULT 'pending',
    PRIMARY KEY (kind,tenant,id)
);
CREATE TABLE documents (
    id CHARACTER VARYING(64) NOT NULL PRIMARY KEY,
    artifact_id CHARACTER VARYING(64) NOT NULL REFERENCES artifacts(id)
);
CREATE TABLE job_inputs (
    job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY REFERENCES jobs(id),
    tenant CHARACTER VARYING(128) NOT NULL,
    artifact_id CHARACTER VARYING(64) NOT NULL REFERENCES artifacts(id),
    source_document_id CHARACTER VARYING(64), source_revision BIGINT
);
CREATE TABLE native_intents (
    job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY REFERENCES jobs(id),
    intent_hash CHARACTER VARYING(128) NOT NULL,
    input_kind CHARACTER VARYING(32) NOT NULL
);
CREATE TABLE document_writes (
    job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY REFERENCES jobs(id),
    kind CHARACTER VARYING(16) NOT NULL,
    new_name CHARACTER VARYING(128), new_name_key CHARACTER VARYING(128),
    target_id CHARACTER VARYING(64), expected_revision BIGINT
);
CREATE TABLE artifact_deletions (
    id CHARACTER VARYING(64) NOT NULL PRIMARY KEY REFERENCES artifacts(id),
    tenant CHARACTER VARYING(128) NOT NULL
);
CREATE TABLE attempts (job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY);
CREATE TABLE dedupe (job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY);
CREATE TABLE audit (job_id CHARACTER VARYING(64) NOT NULL PRIMARY KEY);
CREATE TABLE lomcp_schema (singleton INTEGER PRIMARY KEY, schema_version INTEGER NOT NULL, state VARCHAR(16) NOT NULL);
