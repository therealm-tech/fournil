UPDATE webhooks
SET
    recipient = $3,
    encapsulated_key = $4,
    ciphertext = $5,
    failure = NULL,
    updated_at = now()
WHERE workspace_id = $1 AND id = $2
