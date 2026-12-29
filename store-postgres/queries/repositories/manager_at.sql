SELECT workspace_id
FROM workspace_repositories
WHERE
    forge = $1
    AND repository_path = $2
    AND repository_usage = 'managed'
    AND attached_at <= $3
    AND (detached_at IS NULL OR detached_at > $3)
