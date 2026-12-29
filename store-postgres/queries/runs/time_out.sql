-- Past a row the broker holds, which would keep the other runs from being stopped.
WITH overlong AS (
    SELECT r.run_id
    FROM runs AS r
    LEFT JOIN quota_exceptions AS e ON r.quota_holder = e.user_id
    WHERE
        r.ended_at IS NULL
        AND r.cancel_asked_at IS NULL
        AND r.started_at
        < clock_timestamp() - make_interval(secs => coalesce(e.run_minutes * 60, $1))
    FOR NO KEY UPDATE OF r SKIP LOCKED
)

UPDATE runs AS r
SET
    cancel_asked_at = clock_timestamp(),
    timed_out = TRUE
FROM overlong AS o
WHERE r.run_id = o.run_id
RETURNING r.run_id
