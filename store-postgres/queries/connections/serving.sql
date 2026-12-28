SELECT
    c.id,
    c.workspace_id,
    c.connection_kind,
    c.web_url,
    c.app_id,
    c.recipient,
    c.encapsulated_key,
    c.ciphertext
FROM forge_connections AS c
WHERE
    EXISTS (
        SELECT 1
        FROM workspace_repositories AS r
        WHERE r.connection_id = c.id AND r.detached_at IS NULL
    )
ORDER BY c.id
