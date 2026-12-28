UPDATE workspaces
SET sensitive_paths = $2
WHERE id = $1
