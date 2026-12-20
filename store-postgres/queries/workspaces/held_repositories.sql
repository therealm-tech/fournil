SELECT
    r.workspace_id,
    w.slug AS workspace_slug,
    w.display_name AS workspace_name,
    r.forge,
    r.repository_path,
    r.attached_at
FROM workspace_repositories AS r
INNER JOIN workspaces AS w ON r.workspace_id = w.id
WHERE r.detached_at IS NULL
