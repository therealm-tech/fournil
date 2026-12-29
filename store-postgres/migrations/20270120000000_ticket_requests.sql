-- The tokens created before read, and go on doing nothing else.
ALTER TABLE api_tokens
ADD COLUMN creates_tickets boolean NOT NULL DEFAULT false;

-- The tickets people ask the API to open. The web UI, which opens no forge credential, files a
-- request; a publisher opens the issue; the web UI reads how it ended and deletes the row.
CREATE TABLE ticket_requests (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    draft jsonb NOT NULL,
    filed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Committed before the forge is called: opening an issue twice opens two, so a request a
    -- publisher started is never started again.
    started_at timestamptz,
    opening jsonb,
    CHECK (opening IS null OR started_at IS NOT null)
);

CREATE INDEX ticket_requests_waiting ON ticket_requests (filed_at) WHERE started_at IS null;
CREATE INDEX ticket_requests_workspace ON ticket_requests (workspace_id);
