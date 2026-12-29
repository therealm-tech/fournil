-- Each runner has an id of its own, and shows again and again that it still follows the runs it
-- claimed: a run nobody has shown for too long was that of a runner that died.
ALTER TABLE runs
ADD COLUMN runner_id uuid,
-- On this server's clock, the one they all share.
ADD COLUMN renewed_at timestamptz;

UPDATE runs
SET
    runner_id = gen_random_uuid(),
    renewed_at = claimed_at
WHERE claimed_at IS NOT NULL;

ALTER TABLE runs ADD CONSTRAINT runs_leased CHECK (
    (claimed_at IS NULL) = (runner_id IS NULL)
    AND (claimed_at IS NULL) = (renewed_at IS NULL)
);
