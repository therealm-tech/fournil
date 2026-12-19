SELECT
    forge,
    repository_path,
    attached_at,
    detached_at
FROM workspace_repositories
WHERE workspace_id = $1
ORDER BY forge, repository_path, attached_at
