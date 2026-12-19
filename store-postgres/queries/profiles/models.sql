SELECT
    profile_id,
    model_role,
    provider_id,
    model_id
FROM profile_models
WHERE profile_id = any($1)
