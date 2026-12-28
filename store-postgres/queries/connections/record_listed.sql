UPDATE forge_connections
SET
    listed_at = $2,
    list_due_at = $3
WHERE id = $1 AND ciphertext = $4
