INSERT INTO project_repositories (project_id, stay_id)
SELECT
    p.id AS project_id,
    $2 AS stay_id
FROM projects AS p
WHERE p.workspace_id = $1 AND p.id = any($3)
ON CONFLICT DO NOTHING
