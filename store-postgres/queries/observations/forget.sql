DELETE FROM ticket_observations AS o
WHERE
    NOT EXISTS (
        SELECT 1
        FROM workspace_repositories AS r
        WHERE
            r.forge = o.forge
            AND r.repository_path = o.repository_path
            AND r.repository_usage = 'managed'
            AND r.detached_at IS NULL
    )
