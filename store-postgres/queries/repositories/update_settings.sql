UPDATE workspace_repositories
SET
    concurrency = $4,
    auto_merge = $5,
    allowed_authors = $6,
    sensitive_paths = $7,
    priority_labels = $8,
    allowed_paths = $9,
    tooling = $10,
    tools_image = $11
WHERE
    workspace_id = $1
    AND forge = $2
    AND repository_path = $3
    AND repository_usage = 'managed'
    AND detached_at IS NULL
