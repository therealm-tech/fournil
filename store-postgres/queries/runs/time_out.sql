UPDATE runs AS r
SET
    cancel_asked_at = clock_timestamp(),
    timed_out = TRUE
WHERE
    r.ended_at IS NULL
    AND r.cancel_asked_at IS NULL
    AND r.started_at < clock_timestamp() - make_interval(secs => coalesce(
        (
            SELECT e.run_minutes * 60 FROM quota_exceptions AS e
            WHERE e.user_id = r.quota_holder
        ),
        $1
    ))
RETURNING r.run_id
