SELECT
    base_url,
    nonce,
    ciphertext
FROM model_providers
WHERE workspace_id = $1 AND id = $2 AND ciphertext IS NOT NULL
