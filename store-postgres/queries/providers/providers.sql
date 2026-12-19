SELECT
    id,
    display_name,
    provider_kind,
    base_url,
    created_by,
    created_at,
    updated_at,
    ciphertext IS NOT NULL AS has_credential,
    count(*) OVER () AS total
FROM model_providers
WHERE workspace_id = $1
ORDER BY display_name, id
LIMIT $2 OFFSET $3
