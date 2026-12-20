SELECT
    workspace_id,
    id,
    provider_kind,
    base_url,
    nonce,
    recipient,
    encapsulated_key,
    ciphertext
FROM model_providers
WHERE workspace_id = $1 AND id = $2 AND ciphertext IS NOT NULL
