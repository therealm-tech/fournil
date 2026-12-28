INSERT INTO
    workspace_repositories (
        id, workspace_id, connection_id, forge, repository_path, repository_usage, attached_at
    )
VALUES (
    $1,
    $2,
    $3,
    $4,
    $5,
    $6,
    -- Never before the last stay ended, whenever the date was read.
    greatest($7, (
        SELECT max(r.detached_at)
        FROM workspace_repositories AS r
        WHERE r.forge = $4 AND r.repository_path = $5 AND r.repository_usage = 'managed'
    ))
)
