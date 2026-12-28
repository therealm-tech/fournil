UPDATE workspace_repositories
SET detached_at = $2
WHERE workspace_id = $1 AND detached_at IS NULL
