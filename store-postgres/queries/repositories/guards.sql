SELECT
    r.workspace_id,
    r.forge,
    r.repository_path,
    r.concurrency,
    r.auto_merge,
    r.allowed_authors,
    r.sensitive_paths,
    r.priority_labels,
    r.allowed_paths,
    r.tooling,
    r.tools_image,
    w.sensitive_paths AS workspace_paths
FROM workspace_repositories AS r
INNER JOIN workspaces AS w ON r.workspace_id = w.id
WHERE r.detached_at IS NULL AND r.repository_usage = 'managed'
