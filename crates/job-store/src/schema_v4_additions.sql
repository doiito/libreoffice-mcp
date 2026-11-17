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
