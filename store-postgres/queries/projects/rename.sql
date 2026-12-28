UPDATE projects
SET display_name = $3
WHERE workspace_id = $1 AND id = $2
