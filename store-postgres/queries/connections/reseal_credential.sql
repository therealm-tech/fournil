UPDATE forge_connections
SET
    recipient = $3,
    encapsulated_key = $4,
    ciphertext = $5
WHERE workspace_id = $1 AND id = $2 AND ciphertext = $6
