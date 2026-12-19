UPDATE workspace_members
SET member_role = $3
WHERE workspace_id = $1 AND user_id = $2
