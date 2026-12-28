-- Which projects each stay of a repository belongs to: one at least. A past stay keeps its own,
-- where its history shows.
CREATE TABLE project_repositories (
    project_id uuid NOT NULL REFERENCES projects ON DELETE CASCADE,
    stay_id uuid NOT NULL REFERENCES workspace_repositories ON DELETE CASCADE,
    PRIMARY KEY (project_id, stay_id)
);

CREATE INDEX project_repositories_stay ON project_repositories (stay_id);

INSERT INTO project_repositories (project_id, stay_id)
SELECT
    p.id AS project_id,
    r.id AS stay_id
FROM workspace_repositories AS r
INNER JOIN projects AS p ON r.workspace_id = p.workspace_id AND p.is_default;

CREATE UNIQUE INDEX projects_name ON projects (workspace_id, lower(display_name));
