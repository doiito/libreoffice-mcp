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
