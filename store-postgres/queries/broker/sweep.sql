DELETE FROM broker_access AS a
WHERE NOT EXISTS (
    SELECT 1 FROM runs AS r
    WHERE r.run_id = a.run_id
)
