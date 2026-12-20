SELECT
    provider_kind,
    base_url
FROM model_providers
WHERE workspace_id = $1 AND id = $2
FOR UPDATE
