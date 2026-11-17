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
