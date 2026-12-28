SELECT id
FROM workspace_repositories
WHERE
    forge = $1
    AND repository_path = $2
    AND repository_usage = 'managed'
    AND detached_at IS NULL
FOR UPDATE
