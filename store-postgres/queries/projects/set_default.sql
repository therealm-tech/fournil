UPDATE projects
SET is_default = TRUE
WHERE workspace_id = $1 AND id = $2
