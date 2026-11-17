INSERT INTO template_aliases (tenant, alias, digest, updated_at)
SELECT ?, ?, ?, ? FROM store_config AS s WHERE s.singleton = 1
    AND NOT EXISTS (SELECT 1 FROM template_aliases AS a WHERE a.tenant = ? AND a.alias = ?)
