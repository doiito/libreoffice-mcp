INSERT INTO cas_objects (tenant, digest, size, created_at)
SELECT ?, ?, ?, ? FROM store_config AS s WHERE s.singleton = 1
    AND NOT EXISTS (SELECT 1 FROM cas_objects AS c WHERE c.tenant = ? AND c.digest = ?)
