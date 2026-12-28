-- The stays left in no project join the default one.
INSERT INTO project_repositories (project_id, stay_id)
SELECT
    p.id AS project_id,
    r.id AS stay_id
FROM workspace_repositories AS r
INNER JOIN projects AS p ON r.workspace_id = p.workspace_id AND p.is_default
WHERE
    r.workspace_id = $1
    AND NOT EXISTS (
        SELECT 1
        FROM project_repositories AS m
        WHERE m.stay_id = r.id
    )
