SELECT DISTINCT workspace_id
FROM workspace_repositories
WHERE detached_at IS NULL AND repository_usage = 'managed'
ORDER BY workspace_id
