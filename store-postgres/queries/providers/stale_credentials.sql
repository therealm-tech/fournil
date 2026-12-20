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
WHERE ciphertext IS NOT NULL AND recipient IS DISTINCT FROM $1
ORDER BY workspace_id, id
