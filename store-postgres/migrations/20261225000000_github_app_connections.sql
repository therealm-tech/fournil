-- A GitHub App a workspace creates for itself through a manifest: its private key is the
-- sealed credential, and its id, which signs as it, sits beside it.
ALTER TABLE forge_connections
DROP CONSTRAINT forge_connections_connection_kind_check,
ADD CONSTRAINT forge_connections_connection_kind_check CHECK (
    connection_kind IN ('github_token', 'gitlab_token', 'github_app')
),
ADD COLUMN app_id bigint,
ADD CONSTRAINT forge_connections_app CHECK (
    (connection_kind = 'github_app') = (app_id IS NOT NULL)
);
