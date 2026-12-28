-- The pullers alive, each of which shows it is there: one silent for too long loses its row, and
-- its workspaces with it.
CREATE TABLE pullers (
    id uuid PRIMARY KEY,
    -- On this server's clock, the one they all share.
    seen_at timestamptz NOT NULL
);

-- Which puller reads the repositories of each workspace.
CREATE TABLE puller_workspaces (
    workspace_id uuid PRIMARY KEY REFERENCES workspaces (id) ON DELETE CASCADE,
    puller_id uuid NOT NULL REFERENCES pullers (id) ON DELETE CASCADE
);
CREATE INDEX puller_workspaces_puller ON puller_workspaces (puller_id);
