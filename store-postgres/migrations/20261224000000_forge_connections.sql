-- The credentials each workspace reaches its forges with, sealed with HPKE to the operator's
-- public key, with the public key each is sealed to and the key its sender encapsulated; and what
-- the forge said of each when fournil last asked it: the account it acts as, its scopes, its
-- expiry, and why it no longer serves when the forge refused it.
CREATE TABLE forge_connections (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    display_name text NOT NULL,
    connection_kind text NOT NULL CHECK (connection_kind IN ('github_token', 'gitlab_token')),
    -- The forge's web address, which the credential is sealed for: it goes nowhere else.
    web_url text NOT NULL,
    recipient bytea NOT NULL,
    encapsulated_key bytea NOT NULL,
    ciphertext bytea NOT NULL,
    account_name text NOT NULL,
    scopes text[] NOT NULL DEFAULT '{}',
    expires_at timestamptz,
    checked_at timestamptz NOT NULL,
    unusable_reason text,
    -- The last expiry warning given, in days before it, for the current credential.
    warned_days integer CHECK (warned_days IN (14, 3)),
    created_by uuid REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT forge_connections_name UNIQUE (workspace_id, display_name)
);

CREATE INDEX forge_connections_checked ON forge_connections (checked_at);

CREATE INDEX forge_connections_expiring ON forge_connections (expires_at)
WHERE expires_at IS NOT NULL;
