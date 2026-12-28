-- The projects of each workspace. The default one, created with the workspace and named after it,
-- holds every repository the workspace attaches.
CREATE TABLE projects (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    display_name text NOT NULL,
    is_default boolean NOT NULL DEFAULT FALSE,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX projects_default ON projects (workspace_id) WHERE is_default;

INSERT INTO projects (id, workspace_id, display_name, is_default)
SELECT
    gen_random_uuid() AS id,
    id AS workspace_id,
    display_name,
    TRUE AS is_default
FROM workspaces;

-- The repositories a connection's credential reaches, as the forge last listed them, and whether
-- the credential's owner administers each there.
CREATE TABLE connection_repositories (
    connection_id uuid NOT NULL REFERENCES forge_connections ON DELETE CASCADE,
    repository_path text NOT NULL,
    administered boolean NOT NULL,
    PRIMARY KEY (connection_id, repository_path)
);

ALTER TABLE forge_connections
-- When the forge last listed them; unset until it does for the current credential.
ADD COLUMN listed_at timestamptz,
ADD COLUMN list_due_at timestamptz NOT NULL DEFAULT now();

CREATE INDEX forge_connections_list_due ON forge_connections (list_due_at);

-- A repository is attached through a connection of its workspace, whose credential every call about
-- it uses. The stays before that name forges of the configuration, which no connection reaches:
-- they end here, and their history stays the workspace's.
UPDATE workspace_repositories
SET detached_at = now()
WHERE detached_at IS NULL;

ALTER TABLE workspace_repositories
ADD COLUMN connection_id uuid REFERENCES forge_connections ON DELETE SET NULL,
-- `managed`: fournil works on its tickets. `context`: its agents only read it.
ADD COLUMN repository_usage text NOT NULL DEFAULT 'managed'
CHECK (repository_usage IN ('managed', 'context')),
ADD COLUMN concurrency integer NOT NULL DEFAULT 1 CHECK (concurrency > 0),
ADD COLUMN auto_merge boolean NOT NULL DEFAULT FALSE,
-- The accounts whose issues become tickets; anyone's when unset.
ADD COLUMN allowed_authors text[],
ADD COLUMN sensitive_paths text[] NOT NULL DEFAULT '{}',
ADD CONSTRAINT workspace_repositories_connected CHECK (
    detached_at IS NOT NULL OR connection_id IS NOT NULL
);

ALTER TABLE workspace_repositories ALTER COLUMN repository_usage DROP DEFAULT;

CREATE INDEX workspace_repositories_connection ON workspace_repositories (connection_id)
WHERE detached_at IS NULL;

-- A repository is managed by one workspace at a time, while several may read it as context.
DROP INDEX workspace_repositories_held;

CREATE UNIQUE INDEX workspace_repositories_managed
ON workspace_repositories (forge, repository_path)
WHERE detached_at IS NULL AND repository_usage = 'managed';

CREATE UNIQUE INDEX workspace_repositories_once
ON workspace_repositories (workspace_id, forge, repository_path)
WHERE detached_at IS NULL;
