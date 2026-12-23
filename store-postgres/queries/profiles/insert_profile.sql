INSERT INTO profiles (id, workspace_id, profile_name, attempts, budget_id)
VALUES ($1, $2, $3, $4, $5)
RETURNING id
