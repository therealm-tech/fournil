SELECT count(*)
FROM projects
WHERE workspace_id = $1
