DELETE FROM counted_attempts
WHERE
    (attempt_id, count_key) IN (
        SELECT
            a.attempt_id,
            a.count_key
        FROM counted_attempts AS a
        WHERE a.expires_at <= statement_timestamp()
        ORDER BY a.expires_at
        LIMIT 100
        FOR UPDATE SKIP LOCKED
    )
