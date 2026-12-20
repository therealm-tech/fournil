-- A stay of a repository in a workspace that was deleted: `fournil run` stops the runs on the
-- repository and erases what the workspace's runs left on disk during the stay, then marks it
-- done. The row outlives the workspace, so it carries no foreign key; its id is the stay's.
CREATE TABLE repository_purges (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL,
    forge text NOT NULL,
    repository_path text NOT NULL,
    attached_at timestamptz NOT NULL,
    detached_at timestamptz,
    requested_at timestamptz NOT NULL,
    done_at timestamptz
);

CREATE INDEX repository_purges_pending ON repository_purges (requested_at)
WHERE done_at IS NULL;
