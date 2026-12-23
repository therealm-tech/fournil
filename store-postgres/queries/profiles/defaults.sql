SELECT
    id,
    profile_name,
    budget_unit,
    attempts,
    created_at,
    updated_at,
    per_ticket::text AS per_ticket,
    daily::text AS daily,
    1::bigint AS total
FROM profiles
WHERE workspace_id = $1 AND profile_name IS NULL
