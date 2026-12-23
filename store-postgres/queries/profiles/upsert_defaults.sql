INSERT INTO profiles (id, workspace_id, attempts, budget_id)
VALUES ($1, $2, $3, $4)
ON CONFLICT (workspace_id) WHERE profile_name IS NULL DO UPDATE
    SET
        attempts = excluded.attempts,
        budget_id = excluded.budget_id,
        updated_at = now()
RETURNING id
