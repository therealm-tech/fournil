SELECT
    c.forge,
    c.repository_path
FROM unnest($2::text[], $3::text[]) AS c (forge, repository_path)
INNER JOIN workspace_repositories AS r
    ON
        c.forge = r.forge
        AND c.repository_path = r.repository_path
        AND r.repository_usage = 'managed'
        AND r.detached_at IS NULL
INNER JOIN puller_workspaces AS l
    ON
        r.workspace_id = l.workspace_id
        AND l.puller_id = $1
