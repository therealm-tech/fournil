UPDATE forge_connections
SET
    checked_at = $2,
    unusable_reason = $3
WHERE id = $1 AND ciphertext = $4
