UPDATE workspace_repositories
SET detached_at = $3
WHERE workspace_id = $1 AND connection_id = $2 AND detached_at IS NULL
