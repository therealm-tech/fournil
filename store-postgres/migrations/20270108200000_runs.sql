-- The runs the scheduler asked for, one row each from its filing until the scheduler has read how
-- it ended. A start is a row a runner claims; a cancel is a mark on it.
CREATE TABLE runs (
    run_id text PRIMARY KEY,
    workspace_id uuid NOT NULL,
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue bigint NOT NULL,
    -- The public key of the runner it is asked of, which tells whose run it is until it ends.
    recipient bytea NOT NULL,
    -- What that runner needs to start it, its credentials included, sealed to its key. Erased once
    -- claimed, or once the run can no longer start.
    encapsulated_key bytea,
    ciphertext bytea,
    -- The event to log once the run has started, and the chain it belongs to.
    announcement jsonb NOT NULL,
    cause jsonb NOT NULL,
    filed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    claimed_at timestamptz,
    started_at timestamptz,
    announced_at timestamptz,
    cancel_asked_at timestamptz,
    ended_at timestamptz,
    -- Why it never started.
    failure text,
    CHECK ((encapsulated_key IS NULL) = (ciphertext IS NULL)),
    CHECK ((ciphertext IS NULL) = (claimed_at IS NOT NULL OR ended_at IS NOT NULL)),
    CHECK (started_at IS NULL OR claimed_at IS NOT NULL)
);

-- A ticket has one run at a time.
CREATE UNIQUE INDEX runs_unfinished
ON runs (forge, repository_path, issue)
WHERE ended_at IS NULL;
