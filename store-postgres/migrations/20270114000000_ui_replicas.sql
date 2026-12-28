-- What the UI's replicas count together over a sliding window: failed logins and checks of
-- credentials. An attempt is a row for each of the counts it adds to.
CREATE TABLE counted_attempts (
    attempt_id uuid NOT NULL,
    -- The SHA-256 of what is counted, such as an email and an address: neither is kept in clear.
    count_key bytea NOT NULL,
    -- On this server's clock, the one the replicas share.
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (attempt_id, count_key)
);

CREATE INDEX counted_attempts_key ON counted_attempts (count_key, expires_at);

CREATE INDEX counted_attempts_expiry ON counted_attempts (expires_at);

-- The sessions logged out of, each until its cookie proves nothing any more.
CREATE TABLE revoked_sessions (
    session_id text PRIMARY KEY,
    expires_at timestamptz NOT NULL
);

CREATE INDEX revoked_sessions_expiry ON revoked_sessions (expires_at);
