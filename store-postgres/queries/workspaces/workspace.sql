SELECT
    id,
    slug,
    display_name,
    created_by,
    created_at
FROM workspaces
WHERE id = $1
