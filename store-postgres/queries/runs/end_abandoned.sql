-- One renewed in the future was before the clock was set back.
UPDATE runs
SET
    ended_at = clock_timestamp(),
    failure = CASE
        WHEN claimed_at IS NULL THEN 'asked of runners with another key'
        WHEN started_at IS NULL THEN 'its runner stopped before it started'
    END,
    encapsulated_key = NULL,
    ciphertext = NULL
WHERE
    ended_at IS NULL
    AND (
        (claimed_at IS NULL AND recipient <> $1)
        OR renewed_at NOT BETWEEN
        clock_timestamp() - make_interval(secs => $2)
        AND clock_timestamp() + make_interval(secs => $2)
    )
