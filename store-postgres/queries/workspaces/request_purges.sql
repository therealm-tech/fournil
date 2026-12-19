INSERT INTO
    repository_purges (
        id, workspace_id, forge, repository_path, attached_at, detached_at, requested_at
    )
SELECT
    id,
    workspace_id,
    forge,
    repository_path,
    attached_at,
    detached_at,
    $2 AS requested_at
FROM workspace_repositories
WHERE workspace_id = $1
