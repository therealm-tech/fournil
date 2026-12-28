SELECT DISTINCT
    forge,
    repository_path
FROM workspace_repositories
WHERE detached_at IS NULL
