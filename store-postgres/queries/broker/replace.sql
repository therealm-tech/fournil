DELETE FROM broker_access AS a
WHERE
    a.forge = $1
    AND a.repository_path = $2
    AND a.issue = $3
    AND NOT EXISTS (
        SELECT 1 FROM runs AS r
        WHERE r.run_id = a.run_id
    )
