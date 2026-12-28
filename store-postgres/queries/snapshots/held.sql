SELECT
    forge,
    repository_path
FROM workspace_repositories
WHERE detached_at IS NULL AND repository_usage = 'managed'
