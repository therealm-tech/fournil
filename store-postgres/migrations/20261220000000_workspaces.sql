-- Workspaces: who belongs to each, under which role, how they join, and which managed
-- repositories each one holds. Every slug a workspace ever had stays its own, so that an old
-- URL keeps leading to it and never to another workspace; a deleted workspace's slugs stay
-- taken, by no workspace, and their URLs answer 404.

CREATE TABLE workspaces (
    id uuid PRIMARY KEY,
    slug text NOT NULL UNIQUE,
    display_name text NOT NULL,
    created_by uuid REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE workspace_slugs (
    slug text PRIMARY KEY,
    workspace_id uuid REFERENCES workspaces ON DELETE SET NULL
);

CREATE INDEX workspace_slugs_workspace ON workspace_slugs (workspace_id);

CREATE TABLE workspace_members (
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    member_role text NOT NULL CHECK (member_role IN ('owner', 'admin', 'member', 'viewer')),
    joined_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (workspace_id, user_id)
);

CREATE INDEX workspace_members_user ON workspace_members (user_id);

-- The email is a note for whoever made the link: fournil sends no mail, and the link alone
-- lets the first signed-in account that opens it join.
CREATE TABLE member_invitations (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    digest bytea NOT NULL UNIQUE,
    email text NOT NULL,
    member_role text NOT NULL CHECK (member_role IN ('owner', 'admin', 'member', 'viewer')),
    created_by uuid REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    used_by uuid REFERENCES users ON DELETE SET NULL
);

CREATE INDEX member_invitations_workspace ON member_invitations (workspace_id);

-- A row per stay of a repository in a workspace: what the workspace reads of its history is
-- bounded by when it held it. A repository is in one workspace at a time.
CREATE TABLE workspace_repositories (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    forge text NOT NULL,
    repository_path text NOT NULL,
    attached_at timestamptz NOT NULL DEFAULT now(),
    detached_at timestamptz
);

CREATE UNIQUE INDEX workspace_repositories_held ON workspace_repositories (forge, repository_path)
WHERE detached_at IS NULL;

CREATE INDEX workspace_repositories_workspace ON workspace_repositories (workspace_id);

-- An API token reads one workspace, under its owner's role there. Tokens made before
-- workspaces reach none, and go.
DELETE FROM api_tokens;

ALTER TABLE api_tokens
ADD COLUMN workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE;

CREATE INDEX api_tokens_workspace ON api_tokens (workspace_id, user_id);
