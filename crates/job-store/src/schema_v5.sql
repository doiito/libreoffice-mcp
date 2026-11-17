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
CREATE UNIQUE INDEX artifact_identity ON artifacts(id,tenant);
CREATE UNIQUE INDEX job_identity ON jobs(id,tenant);
CREATE TABLE documents (
    id TEXT PRIMARY KEY, tenant TEXT NOT NULL, name TEXT NOT NULL, name_key TEXT NOT NULL,
    artifact_id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1),
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
    UNIQUE(tenant,name_key), FOREIGN KEY(artifact_id,tenant) REFERENCES artifacts(id,tenant)
) STRICT;
CREATE INDEX document_tenant ON documents(tenant,id);
CREATE INDEX document_artifact ON documents(artifact_id);
CREATE TABLE native_intents (
    job_id TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE, intent_hash TEXT NOT NULL,
    input_kind TEXT NOT NULL CHECK(input_kind IN ('empty','cas','artifact','document'))
) STRICT;
CREATE TABLE job_inputs (
    job_id TEXT PRIMARY KEY, tenant TEXT NOT NULL, artifact_id TEXT NOT NULL,
    source_document_id TEXT, source_revision INTEGER,
    CHECK((source_document_id IS NULL AND source_revision IS NULL) OR (source_document_id IS NOT NULL AND source_revision IS NOT NULL AND source_revision>=1)),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant) ON DELETE CASCADE,
    FOREIGN KEY(artifact_id,tenant) REFERENCES artifacts(id,tenant)
) STRICT;
CREATE INDEX input_artifact ON job_inputs(artifact_id);
CREATE TABLE document_writes (
    job_id TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('new','save')),
    new_name TEXT, new_name_key TEXT, target_id TEXT, expected_revision INTEGER,
    CHECK((kind='new' AND new_name IS NOT NULL AND new_name_key IS NOT NULL AND target_id IS NULL AND expected_revision IS NULL)
       OR (kind='save' AND new_name IS NULL AND new_name_key IS NULL AND target_id IS NOT NULL AND expected_revision IS NOT NULL AND expected_revision>=1))
) STRICT;
CREATE TABLE storage_identity (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), backend TEXT NOT NULL CHECK(backend IN ('local','s3')),
    fingerprint TEXT NOT NULL, deployment_id TEXT NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN ('initializing','active'))
) STRICT;
CREATE TABLE storage_publications (
    kind TEXT NOT NULL CHECK(kind IN ('cas','artifact')), id TEXT NOT NULL, tenant TEXT NOT NULL,
    digest TEXT NOT NULL, size INTEGER NOT NULL CHECK(size>=0),
    job_id TEXT, lease_token TEXT, owner TEXT NOT NULL, created_at INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','aborting')),
    PRIMARY KEY(kind,tenant,id),
    CHECK((kind='cas' AND state='pending' AND id=digest AND job_id IS NULL AND lease_token IS NULL)
       OR (kind='artifact' AND job_id IS NOT NULL AND lease_token IS NOT NULL)),
    FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant)
) STRICT;
CREATE INDEX publication_job ON storage_publications(job_id);
CREATE UNIQUE INDEX publication_attempt ON storage_publications(job_id,lease_token) WHERE kind='artifact';
ALTER TABLE storage_publications ADD COLUMN escrow_bytes INTEGER NOT NULL DEFAULT 0 CHECK(escrow_bytes>=0);
CREATE TABLE object_fences (
    tenant TEXT NOT NULL, id TEXT NOT NULL, original_digest TEXT NOT NULL, original_size INTEGER NOT NULL CHECK(original_size>=0),
    marker_digest TEXT NOT NULL, marker_size INTEGER NOT NULL CHECK(marker_size BETWEEN 1 AND 256),
    state TEXT NOT NULL CHECK(state IN ('installing','sealed')), created_at INTEGER NOT NULL,
    publication_kind TEXT,
    CHECK((state='installing' AND publication_kind IS NOT NULL AND publication_kind='artifact') OR (state='sealed' AND publication_kind IS NULL)),
    PRIMARY KEY(tenant,id),
    FOREIGN KEY(publication_kind,tenant,id) REFERENCES storage_publications(kind,tenant,id)
) STRICT;
CREATE TABLE cas_import_sources (
    kind TEXT NOT NULL DEFAULT 'cas' CHECK(kind='cas'), tenant TEXT NOT NULL, digest TEXT NOT NULL,
    alias TEXT, phase TEXT NOT NULL CHECK(phase IN ('staging','ready','committed')),
    can_abandon INTEGER NOT NULL CHECK(can_abandon IN (0,1)),
    PRIMARY KEY(tenant,digest), UNIQUE(tenant,alias),
    FOREIGN KEY(kind,tenant,digest) REFERENCES storage_publications(kind,tenant,id) ON DELETE CASCADE
) STRICT;
