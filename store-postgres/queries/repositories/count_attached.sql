SELECT count(*)
FROM workspace_repositories
WHERE workspace_id = $1 AND detached_at IS NULL
