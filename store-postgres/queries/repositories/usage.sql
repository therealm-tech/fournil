SELECT repository_usage
FROM workspace_repositories
WHERE workspace_id = $1 AND forge = $2 AND repository_path = $3 AND detached_at IS NULL
