SELECT
    id,
    workspace_id,
    chat_kind,
    recipient,
    encapsulated_key,
    ciphertext
FROM webhooks
WHERE workspace_id = $1
ORDER BY display_name, id
