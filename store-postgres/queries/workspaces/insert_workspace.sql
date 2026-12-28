INSERT INTO workspaces (id, slug, display_name, created_by, sensitive_paths)
VALUES ($1, $2, $3, $4, $5)
RETURNING
    id,
    slug,
    display_name,
    created_by,
    created_at
