INSERT INTO workspace_members (workspace_id, user_id, member_role)
VALUES ($1, $2, $3)
ON CONFLICT (workspace_id, user_id) DO NOTHING
RETURNING user_id
