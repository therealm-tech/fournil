SELECT
    r.workspace_id,
    r.connection_id,
    r.forge,
    r.repository_path,
    r.repository_usage,
    r.attached_at,
    r.concurrency,
    r.auto_merge,
    r.allowed_authors,
    r.sensitive_paths,
    r.priority_labels,
    r.allowed_paths,
    r.tooling,
    r.tools_image,
    c.unusable_reason IS NULL AS connected
FROM workspace_repositories AS r
INNER JOIN forge_connections AS c ON r.connection_id = c.id
WHERE r.detached_at IS NULL
ORDER BY r.workspace_id, r.forge, r.repository_path
