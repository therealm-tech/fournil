UPDATE profiles
SET
    attempts = $3,
    budget_id = $4,
    updated_at = now()
WHERE workspace_id = $1 AND profile_name = $2
RETURNING id
