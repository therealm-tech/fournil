INSERT INTO profile_models (workspace_id, profile_id, model_role, provider_id, model_id)
SELECT
    $1::uuid AS workspace_id,
    $2::uuid AS profile_id,
    chosen.model_role,
    chosen.provider_id,
    chosen.model_id
FROM unnest($3::text[], $4::uuid[], $5::text[]) AS chosen (model_role, provider_id, model_id)
