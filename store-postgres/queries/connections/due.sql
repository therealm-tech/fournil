SELECT
    id,
    workspace_id,
    connection_kind,
    web_url,
    app_id,
    recipient,
    encapsulated_key,
    ciphertext
FROM forge_connections
WHERE checked_at < $1
ORDER BY checked_at, id
LIMIT $2
