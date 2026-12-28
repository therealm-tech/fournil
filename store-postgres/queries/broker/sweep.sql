DELETE FROM broker_access AS a
WHERE
    a.opened_at < now() - interval '1 minute'
    AND NOT EXISTS (
        SELECT 1 FROM runs AS r
        WHERE r.run_id = a.run_id
    )
