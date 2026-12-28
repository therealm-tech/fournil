UPDATE runs
SET
    ended_at = clock_timestamp(),
    failure = CASE WHEN started_at IS NULL THEN 'its runner lost it before it started' END
WHERE
    recipient = $1
    AND claimed_at IS NOT NULL
    AND ended_at IS NULL
    AND run_id <> all($2)
