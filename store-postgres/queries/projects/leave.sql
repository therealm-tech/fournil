DELETE FROM project_repositories
WHERE stay_id = $1 AND project_id = any($2)
