UPDATE forge_connections
SET checked_at = $2
WHERE id = $1 AND ciphertext = $3
