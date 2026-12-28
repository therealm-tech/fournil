-- A row locked is that of a puller at work. One seen in the future was before the clock was set
-- back.
DELETE FROM pullers
WHERE
    id IN (
        SELECT p.id
        FROM pullers AS p
        WHERE
            p.seen_at NOT BETWEEN
            clock_timestamp() - make_interval(secs => $1)
            AND clock_timestamp() + make_interval(secs => $1)
        FOR UPDATE SKIP LOCKED
    )
