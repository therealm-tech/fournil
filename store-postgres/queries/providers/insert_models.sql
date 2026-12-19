INSERT INTO provider_models (provider_id, model_id, input_usd_per_mtok, output_usd_per_mtok)
SELECT
    $1::uuid AS provider_id,
    declared.model_id,
    declared.input_usd_per_mtok,
    declared.output_usd_per_mtok
FROM unnest($2::text[], $3::float8[], $4::float8[]) AS declared (
    model_id, input_usd_per_mtok, output_usd_per_mtok
)
