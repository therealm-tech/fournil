SELECT
    w.id,
    w.slug,
    w.display_name,
    w.created_by,
    w.created_at
FROM workspace_slugs AS s
INNER JOIN workspaces AS w ON s.workspace_id = w.id
WHERE s.slug = $1
