-- Generated from crates/job-store/src/schema.sql
-- source_sha256=ef61c26b242ae919aa963c75772f6f5659df757b971c1ceec98ad194f22bae8c
-- Reviewed physical adapter: ADR-0049. Do not edit by hand.
CREATE TABLE lomcp_schema (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    schema_version INTEGER NOT NULL CHECK(schema_version=10),
    source_sha256 VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    authority_sha256 VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    physical_sha256 VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    state VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(state IN ('applying','active')),
    migration_step INTEGER NOT NULL CHECK(migration_step>=0),
    applied_at DECIMAL(19,0) NOT NULL CHECK(applied_at>=0),
    CHECK((state='applying' AND physical_sha256 IS NULL) OR
          (state='active' AND physical_sha256 IS NOT NULL))
) ENGINE=InnoDB;
CREATE TABLE store_config (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    policy MEDIUMTEXT NOT NULL CHECK(OCTET_LENGTH(policy)<=33554432)
) ENGINE=InnoDB;
CREATE TABLE jobs (
    id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    operation VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(operation IN ('analyze','fill','document')),
    input_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    engine_revision VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    request_hash VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    context MEDIUMTEXT CHECK(OCTET_LENGTH(context)<=33554432),
    body MEDIUMTEXT CHECK(OCTET_LENGTH(body)<=33554432),
    state VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(state IN ('queued','running','succeeded','failed','cancelled','expired')),
    created_at DECIMAL(19,0) NOT NULL,
    updated_at DECIMAL(19,0) NOT NULL,
    available_at DECIMAL(19,0) NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 0 CHECK(attempt BETWEEN 0 AND 2),
    lease_token VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    owner VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    lease_until DECIMAL(19,0),
    timeout_ms DECIMAL(19,0) NOT NULL,
    reserved_bytes DECIMAL(19,0) NOT NULL CHECK(reserved_bytes >= 0),
    stage VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    result MEDIUMTEXT CHECK(OCTET_LENGTH(result)<=33554432),
    error_code VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    finished_at DECIMAL(19,0),
    result_expires_at DECIMAL(19,0),
    CHECK((state = 'running' AND lease_token IS NOT NULL AND owner IS NOT NULL AND lease_until IS NOT NULL)
       OR (state <> 'running' AND lease_token IS NULL AND owner IS NULL AND lease_until IS NULL)),
    CHECK((state IN ('queued','running') AND finished_at IS NULL AND result_expires_at IS NULL)
       OR (state NOT IN ('queued','running') AND finished_at IS NOT NULL AND result_expires_at IS NOT NULL)),
    CHECK(state IN ('queued','running') OR reserved_bytes = 0)
) ENGINE=InnoDB;
CREATE INDEX job_queue ON jobs(state,available_at,created_at,id);
CREATE INDEX job_tenant ON jobs(tenant, created_at, id);
CREATE INDEX job_leases ON jobs(state,lease_until);
CREATE TABLE dedupe (
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    "key" VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    request_hash VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL REFERENCES jobs(id),
    expires_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(tenant,"key")
) ENGINE=InnoDB;
CREATE INDEX dedupe_expiry ON dedupe(expires_at);
CREATE TABLE attempts (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL REFERENCES jobs(id),
    attempt INTEGER NOT NULL,
    token VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL UNIQUE,
    owner VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    started_at DECIMAL(19,0) NOT NULL,
    ended_at DECIMAL(19,0),
    outcome VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    PRIMARY KEY(job_id,attempt)
) ENGINE=InnoDB;
CREATE TABLE artifacts (
    id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL UNIQUE REFERENCES jobs(id),
    digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    size DECIMAL(19,0) NOT NULL CHECK(size >= 0),
    created_at DECIMAL(19,0) NOT NULL,
    expires_at DECIMAL(19,0) NOT NULL,
    media_type VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL DEFAULT 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
      CHECK(media_type IN ('application/vnd.openxmlformats-officedocument.wordprocessingml.document','application/x-ndjson'))
) ENGINE=InnoDB;
CREATE INDEX artifact_tenant ON artifacts(tenant);
CREATE INDEX artifact_expiry ON artifacts(expires_at);
CREATE TABLE artifact_deletions (
    id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL
) ENGINE=InnoDB;
CREATE TABLE audit (
    sequence INTEGER NOT NULL,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL REFERENCES jobs(id),
    event VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    payload MEDIUMTEXT CHECK(OCTET_LENGTH(payload)<=33554432),
    created_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(job_id,sequence)
) ENGINE=InnoDB;
CREATE INDEX audit_job ON audit(tenant,job_id,sequence);
CREATE INDEX audit_expiry ON audit(created_at);
CREATE TABLE cas_objects (
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    size DECIMAL(19,0) NOT NULL CHECK(size >= 0),
    created_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(tenant,digest)
) ENGINE=InnoDB;
CREATE TABLE template_aliases (
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    alias VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    updated_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(tenant,alias),
    FOREIGN KEY(tenant,digest) REFERENCES cas_objects(tenant,digest)
) ENGINE=InnoDB;
CREATE UNIQUE INDEX artifact_identity ON artifacts(id,tenant);
CREATE UNIQUE INDEX job_identity ON jobs(id,tenant);
CREATE TABLE documents (
    id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    name VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    name_key VARCHAR(512) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    artifact_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>=1),
    created_at DECIMAL(19,0) NOT NULL,
    updated_at DECIMAL(19,0) NOT NULL,
    UNIQUE(tenant,name_key),
    FOREIGN KEY(artifact_id,tenant) REFERENCES artifacts(id,tenant)
) ENGINE=InnoDB;
CREATE INDEX document_tenant ON documents(tenant,id);
CREATE INDEX document_artifact ON documents(artifact_id);
CREATE TABLE native_intents (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    intent_hash VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    input_kind VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(input_kind IN ('empty','cas','artifact','document'))
) ENGINE=InnoDB;
CREATE TABLE job_inputs (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    artifact_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    source_document_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    source_revision INTEGER,
    CHECK((source_document_id IS NULL AND source_revision IS NULL) OR (source_document_id IS NOT NULL AND source_revision IS NOT NULL AND source_revision>=1)),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant) ON DELETE CASCADE,
    FOREIGN KEY(artifact_id,tenant) REFERENCES artifacts(id,tenant)
) ENGINE=InnoDB;
CREATE INDEX input_artifact ON job_inputs(artifact_id);
CREATE TABLE document_writes (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    kind VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(kind IN ('new','save')),
    new_name VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    new_name_key VARCHAR(512) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    target_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    expected_revision INTEGER,
    CHECK((kind='new' AND new_name IS NOT NULL AND new_name_key IS NOT NULL AND target_id IS NULL AND expected_revision IS NULL)
       OR (kind='save' AND new_name IS NULL AND new_name_key IS NULL AND target_id IS NOT NULL AND expected_revision IS NOT NULL AND expected_revision>=1))
) ENGINE=InnoDB;
CREATE TABLE storage_identity (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    backend VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(backend IN ('local','s3')),
    fingerprint VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    deployment_id VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    phase VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(phase IN ('initializing','active'))
) ENGINE=InnoDB;
CREATE TABLE storage_publications (
    kind VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(kind IN ('cas','artifact')),
    id VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    size DECIMAL(19,0) NOT NULL CHECK(size>=0),
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    lease_token VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    owner VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    created_at DECIMAL(19,0) NOT NULL,
    state VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','aborting')),
    PRIMARY KEY(kind,tenant,id),
    CHECK((kind='cas' AND state='pending' AND id=digest AND job_id IS NULL AND lease_token IS NULL)
       OR (kind='artifact' AND job_id IS NOT NULL AND lease_token IS NOT NULL)),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant)
) ENGINE=InnoDB;
CREATE INDEX publication_job ON storage_publications(job_id);
CREATE UNIQUE INDEX publication_attempt ON storage_publications(job_id,lease_token);
ALTER TABLE storage_publications ADD COLUMN escrow_bytes DECIMAL(19,0) NOT NULL DEFAULT 0 CHECK(escrow_bytes>=0);
CREATE TABLE object_fences (
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    original_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    original_size DECIMAL(19,0) NOT NULL CHECK(original_size>=0),
    marker_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    marker_size DECIMAL(19,0) NOT NULL CHECK(marker_size BETWEEN 1 AND 256),
    state VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(state IN ('installing','sealed')),
    created_at DECIMAL(19,0) NOT NULL,
    publication_kind VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    CHECK((state='installing' AND publication_kind IS NOT NULL AND publication_kind='artifact') OR (state='sealed' AND publication_kind IS NULL)),
    PRIMARY KEY(tenant,id),
    FOREIGN KEY(publication_kind,tenant,id) REFERENCES storage_publications(kind,tenant,id)
) ENGINE=InnoDB;
CREATE TABLE cas_import_sources (
    kind VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL DEFAULT 'cas' CHECK(kind='cas'),
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    alias VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    phase VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(phase IN ('staging','ready','committed')),
    can_abandon INTEGER NOT NULL CHECK(can_abandon IN (0,1)),
    PRIMARY KEY(tenant,digest),
    UNIQUE(tenant,alias),
    FOREIGN KEY(kind,tenant,digest) REFERENCES storage_publications(kind,tenant,id) ON DELETE CASCADE
) ENGINE=InnoDB;
CREATE TABLE llm_days (
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    day DECIMAL(19,0) NOT NULL CHECK(day>=0),
    token_limit DECIMAL(19,0) NOT NULL CHECK(token_limit BETWEEN 1 AND 1000000000000),
    charged DECIMAL(19,0) NOT NULL CHECK(charged>=0),
    over_budget INTEGER NOT NULL CHECK(over_budget IN (0,1)),
    created_at DECIMAL(19,0) NOT NULL,
    updated_at DECIMAL(19,0) NOT NULL,
    PRIMARY KEY(tenant,day)
) ENGINE=InnoDB;
CREATE TABLE llm_jobs (
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    execution_digest VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    token_limit DECIMAL(19,0) NOT NULL CHECK(token_limit BETWEEN 1 AND 10000000),
    charged DECIMAL(19,0) NOT NULL CHECK(charged>=0),
    preview_only INTEGER NOT NULL CHECK(preview_only IN (0,1)),
    network_seen INTEGER NOT NULL CHECK(network_seen IN (0,1)),
    created_at DECIMAL(19,0) NOT NULL,
    updated_at DECIMAL(19,0) NOT NULL,
    UNIQUE(job_id,tenant),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant) ON DELETE CASCADE
) ENGINE=InnoDB;
CREATE UNIQUE INDEX llm_attempt_identity ON attempts(job_id,attempt,token);
CREATE TABLE llm_calls (
    id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin PRIMARY KEY,
    tenant VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    job_id VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    job_attempt INTEGER NOT NULL,
    lease_token VARCHAR(128) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    owner VARCHAR(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL,
    batch INTEGER NOT NULL CHECK(batch BETWEEN 0 AND 63),
    attempt INTEGER NOT NULL CHECK(attempt BETWEEN 1 AND 3),
    request_digest MEDIUMTEXT NOT NULL CHECK(OCTET_LENGTH(request_digest)<=33554432),
    day DECIMAL(19,0) NOT NULL,
    reserved DECIMAL(19,0) NOT NULL CHECK(reserved BETWEEN 1 AND 32768),
    charged DECIMAL(19,0) NOT NULL CHECK(charged>=0),
    state VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin NOT NULL CHECK(state IN ('reserved','sent','settled','unknown','released')),
    input_tokens DECIMAL(19,0),
    output_tokens DECIMAL(19,0),
    unknown_reason VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin,
    created_at DECIMAL(19,0) NOT NULL,
    updated_at DECIMAL(19,0) NOT NULL,
    sent_at DECIMAL(19,0),
    UNIQUE(job_id,lease_token,batch,attempt),
    FOREIGN KEY(job_id,tenant) REFERENCES llm_jobs(job_id,tenant) ON DELETE CASCADE,
    FOREIGN KEY(job_id,job_attempt,lease_token) REFERENCES attempts(job_id,attempt,token),
    FOREIGN KEY(tenant,day) REFERENCES llm_days(tenant,day),
    CHECK((state IN ('reserved','sent','unknown') AND charged=reserved AND input_tokens IS NULL AND output_tokens IS NULL)
       OR (state='released' AND charged=0 AND input_tokens IS NULL AND output_tokens IS NULL)
       OR (state='settled' AND input_tokens IS NOT NULL AND output_tokens IS NOT NULL AND input_tokens>=0 AND output_tokens>=0 AND input_tokens+output_tokens BETWEEN 1 AND 10000000 AND charged=input_tokens+output_tokens)),
    CHECK((state IN ('reserved','released') AND sent_at IS NULL) OR (state IN ('sent','settled','unknown') AND sent_at IS NOT NULL)),
    CHECK((state='unknown' AND unknown_reason IS NOT NULL AND unknown_reason IN ('timeout','transport','cancelled','interrupted','protocol','output_limit'))
       OR (state<>'unknown' AND unknown_reason IS NULL))
) ENGINE=InnoDB;
CREATE INDEX llm_call_job ON llm_calls(job_id,state);
CREATE INDEX llm_call_day ON llm_calls(tenant,day);
