SELECT EXISTS(
    SELECT 1
    FROM forge_connections
    WHERE workspace_id = $1 AND display_name = $2
)
