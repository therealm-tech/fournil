UPDATE forge_connections
SET
    display_name = $3,
    updated_at = now()
WHERE workspace_id = $1 AND id = $2
