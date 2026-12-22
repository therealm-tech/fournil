SELECT
    c.id,
    c.workspace_id,
    w.slug AS workspace_slug,
    c.display_name,
    c.connection_kind,
    c.web_url,
    c.account_name,
    c.expires_at,
    c.warned_days
FROM forge_connections AS c
INNER JOIN workspaces AS w ON c.workspace_id = w.id
WHERE
    c.expires_at <= $1
    AND (c.warned_days IS NULL OR c.warned_days > $2)
ORDER BY c.expires_at, c.id
