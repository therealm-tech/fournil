SELECT r.repository_path
FROM project_repositories AS m
INNER JOIN workspace_repositories AS r ON m.stay_id = r.id
WHERE
    m.project_id = $2
    AND r.workspace_id = $1
    AND r.detached_at IS NULL
    AND EXISTS (
        SELECT 1
        FROM runs AS u
        WHERE
            u.workspace_id = r.workspace_id
            AND u.forge = r.forge
            AND u.repository_path = r.repository_path
            AND u.ended_at IS NULL
    )
ORDER BY r.repository_path
LIMIT 1
