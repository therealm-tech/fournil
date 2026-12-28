SELECT
    workspace_id,
    connection_id,
    forge,
    repository_path,
    repository_usage,
    attached_at,
    concurrency,
    auto_merge,
    allowed_authors,
    sensitive_paths
FROM workspace_repositories
WHERE detached_at IS NULL
ORDER BY workspace_id, forge, repository_path
