SELECT
    c.repository_path,
    c.administered,
    own.repository_usage AS attached_as,
    other.id IS NOT NULL AS managed_elsewhere,
    count(*) OVER () AS total
FROM connection_repositories AS c
LEFT JOIN workspace_repositories AS own
    ON
        c.repository_path = own.repository_path
        AND own.workspace_id = $1
        AND own.forge = $3
        AND own.detached_at IS NULL
LEFT JOIN workspace_repositories AS other
    ON
        c.repository_path = other.repository_path
        AND other.workspace_id <> $1
        AND other.forge = $3
        AND other.repository_usage = 'managed'
        AND other.detached_at IS NULL
WHERE c.connection_id = $2 AND strpos(lower(c.repository_path), lower($4)) > 0
ORDER BY c.repository_path
LIMIT $5 OFFSET $6
