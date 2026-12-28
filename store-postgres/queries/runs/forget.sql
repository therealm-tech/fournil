DELETE FROM runs
WHERE run_id = $1 AND ended_at IS NOT NULL
