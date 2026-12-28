SELECT
    id,
    display_name
FROM projects
WHERE workspace_id = $1 AND is_default
