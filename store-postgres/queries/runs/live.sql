SELECT run_id FROM runs
WHERE run_id = any($1) AND claimed_at IS NOT NULL AND ended_at IS NULL
