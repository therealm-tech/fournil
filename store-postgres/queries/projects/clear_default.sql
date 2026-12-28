UPDATE projects
SET is_default = FALSE
WHERE workspace_id = $1 AND is_default
