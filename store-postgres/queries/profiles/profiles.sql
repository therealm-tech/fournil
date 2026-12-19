SELECT
    id,
    profile_name,
    budget_unit,
    attempts,
    created_at,
    updated_at,
    per_ticket::text AS per_ticket,
    daily::text AS daily,
    per_milestone::text AS per_milestone,
    per_release::text AS per_release,
    count(*) OVER () AS total
FROM profiles
WHERE workspace_id = $1 AND profile_name IS NOT NULL
ORDER BY profile_name
LIMIT $2 OFFSET $3
