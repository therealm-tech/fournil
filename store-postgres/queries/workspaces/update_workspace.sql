UPDATE workspaces
SET slug = $2, display_name = $3
WHERE id = $1
RETURNING
    id,
    slug,
    display_name,
    created_by,
    created_at
