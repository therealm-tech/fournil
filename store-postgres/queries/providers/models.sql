SELECT
    provider_id,
    model_id,
    input_usd_per_mtok::float8 AS input_usd_per_mtok,
    output_usd_per_mtok::float8 AS output_usd_per_mtok
FROM provider_models
WHERE provider_id = any($1)
ORDER BY provider_id, model_id
