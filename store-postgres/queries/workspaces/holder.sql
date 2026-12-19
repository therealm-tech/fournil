SELECT workspace_id
FROM workspace_repositories
WHERE forge = $1 AND repository_path = $2 AND detached_at IS NULL
