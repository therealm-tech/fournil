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
WHERE list_due_at <= $1
ORDER BY list_due_at, id
LIMIT $2
