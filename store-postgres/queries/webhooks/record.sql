UPDATE webhooks
SET failure = $3
WHERE id = $1 AND ciphertext = $2 AND failure IS DISTINCT FROM $3
