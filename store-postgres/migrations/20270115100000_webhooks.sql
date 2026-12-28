-- The chat webhooks each workspace is told through of what a person must act on. A webhook's URL
-- grants posting: it is sealed with HPKE to the operator's public key, as a forge credential is.
CREATE TABLE webhooks (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    display_name text NOT NULL,
    chat_kind text NOT NULL CHECK (chat_kind IN ('slack', 'discord', 'teams')),
    recipient bytea NOT NULL,
    encapsulated_key bytea NOT NULL,
    ciphertext bytea NOT NULL,
    -- Why the last message did not go through; null when it did.
    failure text,
    created_by uuid REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT webhooks_name UNIQUE (workspace_id, display_name)
);
