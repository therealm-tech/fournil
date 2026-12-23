UPDATE profiles
SET
    budget_unit = $3,
    per_ticket = $4::numeric,
    attempts = $5,
    daily = $6::numeric,
    updated_at = now()
WHERE workspace_id = $1 AND profile_name = $2
RETURNING id
