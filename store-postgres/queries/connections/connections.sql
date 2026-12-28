SELECT
    id,
    display_name,
    connection_kind,
    web_url,
    app_id,
    account_name,
    scopes,
    expires_at,
    checked_at,
    listed_at,
    unusable_reason,
    created_by,
    created_at,
    updated_at,
    count(*) OVER () AS total
FROM forge_connections
WHERE workspace_id = $1
ORDER BY display_name, id
LIMIT $2 OFFSET $3
