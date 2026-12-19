SELECT
    id,
    display_name,
    provider_kind,
    base_url,
    created_by,
    created_at,
    updated_at,
    1::bigint AS total,
    ciphertext IS NOT NULL AS has_credential
FROM model_providers
WHERE workspace_id = $1 AND id = $2
