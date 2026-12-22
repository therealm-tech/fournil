SELECT
    id,
    workspace_id,
    connection_kind,
    web_url,
    recipient,
    encapsulated_key,
    ciphertext
FROM forge_connections
WHERE recipient <> $1
ORDER BY workspace_id, id
