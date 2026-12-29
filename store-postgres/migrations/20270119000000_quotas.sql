-- What a user may use beyond, or below, the quotas of the instance's configuration.
CREATE TABLE quota_exceptions (
    user_id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    -- NULL for the instance's own.
    concurrent_runs integer CHECK (concurrent_runs > 0),
    run_minutes integer CHECK (run_minutes BETWEEN 1 AND 525600),
    CHECK (num_nonnulls(concurrent_runs, run_minutes) > 0)
);

ALTER TABLE runs
ADD COLUMN timed_out boolean NOT NULL DEFAULT FALSE,
-- The user who created the workspace, or the workspace itself when that account is gone. Kept
-- here so that deleting the workspace frees no place in its creator's quota. No reference: the
-- run outlives both.
ADD COLUMN quota_holder uuid;

UPDATE runs
SET
    quota_holder = coalesce(
        (
            SELECT w.created_by FROM workspaces AS w
            WHERE w.id = runs.workspace_id
        ),
        workspace_id
    );

ALTER TABLE runs ALTER COLUMN quota_holder SET NOT NULL;
