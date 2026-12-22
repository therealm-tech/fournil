UPDATE model_providers
SET
    recipient = $3,
    encapsulated_key = $4,
    ciphertext = $5,
    nonce = NULL
WHERE workspace_id = $1 AND id = $2 AND ciphertext = $6
