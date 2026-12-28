-- What the puller last read of each repository a workspace holds, which the scheduler works
-- from: every pass replaces the rows of the one before. Unlike `ticket_observations`, it holds
-- the issues' bodies and comments, which the web UI's role does not read.
CREATE TABLE repository_snapshots (
    forge text NOT NULL,
    repository_path text NOT NULL,
    -- When the pass started, on this server's clock: the scheduler compares it with the end of
    -- its own last tick.
    taken_at timestamptz NOT NULL,
    -- The chain of events the pass started, the same for all its rows.
    cause jsonb NOT NULL,
    -- None when the pass could not read the repository, whose tickets are then unseen, not gone.
    observation jsonb,
    PRIMARY KEY (forge, repository_path)
);
