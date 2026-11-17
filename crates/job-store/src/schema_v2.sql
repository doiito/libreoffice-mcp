CREATE TABLE store_config (singleton INTEGER PRIMARY KEY CHECK(singleton = 1), policy TEXT NOT NULL) STRICT;
CREATE TABLE jobs (
    id TEXT PRIMARY KEY, tenant TEXT NOT NULL, operation TEXT NOT NULL CHECK(operation IN ('analyze','fill','document')),
    input_digest TEXT NOT NULL, engine_revision TEXT NOT NULL, request_hash TEXT NOT NULL,
    context TEXT, body TEXT, state TEXT NOT NULL CHECK(state IN ('queued','running','succeeded','failed','cancelled','expired')),
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, available_at INTEGER NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 0 CHECK(attempt BETWEEN 0 AND 2),
    lease_token TEXT, owner TEXT, lease_until INTEGER, timeout_ms INTEGER NOT NULL,
    reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes >= 0), stage TEXT NOT NULL,
    result TEXT, error_code TEXT, finished_at INTEGER, result_expires_at INTEGER,
    CHECK((state = 'running' AND lease_token IS NOT NULL AND owner IS NOT NULL AND lease_until IS NOT NULL)
       OR (state <> 'running' AND lease_token IS NULL AND owner IS NULL AND lease_until IS NULL)),
    CHECK((state IN ('queued','running') AND finished_at IS NULL AND result_expires_at IS NULL)
       OR (state NOT IN ('queued','running') AND finished_at IS NOT NULL AND result_expires_at IS NOT NULL)),
    CHECK(state IN ('queued','running') OR reserved_bytes = 0)
) STRICT;
CREATE INDEX job_queue ON jobs(available_at, created_at, id) WHERE state = 'queued';
CREATE INDEX job_tenant ON jobs(tenant, created_at, id);
CREATE INDEX job_leases ON jobs(lease_until) WHERE state = 'running';
CREATE TABLE dedupe (
    tenant TEXT NOT NULL, key TEXT NOT NULL, request_hash TEXT NOT NULL,
    job_id TEXT NOT NULL REFERENCES jobs(id), expires_at INTEGER NOT NULL,
    PRIMARY KEY(tenant,key)
) STRICT;
CREATE INDEX dedupe_expiry ON dedupe(expires_at);
CREATE TABLE attempts (
    job_id TEXT NOT NULL REFERENCES jobs(id), attempt INTEGER NOT NULL, token TEXT NOT NULL UNIQUE,
    owner TEXT NOT NULL, started_at INTEGER NOT NULL, ended_at INTEGER, outcome TEXT,
    PRIMARY KEY(job_id,attempt)
) STRICT;
CREATE TABLE artifacts (
    id TEXT PRIMARY KEY, tenant TEXT NOT NULL, job_id TEXT NOT NULL UNIQUE REFERENCES jobs(id),
    digest TEXT NOT NULL, size INTEGER NOT NULL CHECK(size >= 0),
    created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
    media_type TEXT NOT NULL DEFAULT 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
      CHECK(media_type IN ('application/vnd.openxmlformats-officedocument.wordprocessingml.document','application/x-ndjson'))
) STRICT;
CREATE INDEX artifact_tenant ON artifacts(tenant);
CREATE INDEX artifact_expiry ON artifacts(expires_at);
CREATE TABLE artifact_deletions (
    id TEXT PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE, tenant TEXT NOT NULL
) STRICT;
CREATE TABLE audit (
    sequence INTEGER NOT NULL, tenant TEXT NOT NULL, job_id TEXT NOT NULL REFERENCES jobs(id),
    event TEXT NOT NULL, payload TEXT, created_at INTEGER NOT NULL, PRIMARY KEY(job_id,sequence)
) STRICT;
CREATE INDEX audit_job ON audit(tenant,job_id,sequence);
CREATE INDEX audit_expiry ON audit(created_at);
CREATE TABLE cas_objects (
    tenant TEXT NOT NULL, digest TEXT NOT NULL, size INTEGER NOT NULL CHECK(size >= 0), created_at INTEGER NOT NULL,
    PRIMARY KEY(tenant,digest)
) STRICT;
CREATE TABLE template_aliases (
    tenant TEXT NOT NULL, alias TEXT NOT NULL, digest TEXT NOT NULL, updated_at INTEGER NOT NULL,
    PRIMARY KEY(tenant,alias), FOREIGN KEY(tenant,digest) REFERENCES cas_objects(tenant,digest)
) STRICT;
