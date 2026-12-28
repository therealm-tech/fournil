SELECT
    id,
    workspace_id,
    chat_kind,
    recipient,
    encapsulated_key,
    ciphertext
FROM webhooks
WHERE recipient <> $1
ORDER BY workspace_id, id
