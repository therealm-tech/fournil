UPDATE workspace_repositories
SET detached_at = $4
WHERE workspace_id = $1 AND forge = $2 AND repository_path = $3 AND detached_at IS NULL
