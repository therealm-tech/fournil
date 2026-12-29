SELECT count(*) FROM runs
WHERE
    claimed_at IS NULL
    AND ended_at IS NULL
    AND recipient = $1
    AND filed_at < clock_timestamp() - make_interval(secs => $2)
