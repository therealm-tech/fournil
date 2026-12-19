INSERT INTO workspace_slugs (slug, workspace_id)
VALUES ($1, $2)
ON CONFLICT (slug) DO UPDATE
    SET workspace_id = excluded.workspace_id
    WHERE workspace_slugs.workspace_id = excluded.workspace_id
RETURNING slug
