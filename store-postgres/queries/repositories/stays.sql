SELECT
    workspace_id,
    connection_id,
    forge,
    repository_path,
    repository_usage,
    attached_at,
    detached_at,
    concurrency,
    auto_merge,
    allowed_authors,
    sensitive_paths,
    priority_labels,
    allowed_paths,
    tooling,
    tools_image
FROM workspace_repositories
WHERE workspace_id = $1
ORDER BY forge, repository_path, attached_at
