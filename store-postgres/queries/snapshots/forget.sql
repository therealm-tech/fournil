DELETE FROM repository_snapshots AS s
WHERE
    NOT EXISTS (
        SELECT 1
        FROM workspace_repositories AS r
        WHERE
            r.forge = s.forge
            AND r.repository_path = s.repository_path
            AND r.repository_usage = 'managed'
            AND r.detached_at IS NULL
    )
