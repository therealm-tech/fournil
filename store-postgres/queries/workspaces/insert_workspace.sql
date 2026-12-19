INSERT INTO workspaces (id, slug, display_name, created_by)
VALUES ($1, $2, $3, $4)
RETURNING
    id,
    slug,
    display_name,
    created_by,
    created_at
