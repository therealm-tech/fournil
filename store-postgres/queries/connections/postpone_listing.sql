UPDATE forge_connections
SET
    list_due_at = $2,
    listed_at = CASE WHEN $4 THEN NULL ELSE listed_at END
WHERE id = $1 AND ciphertext = $3
