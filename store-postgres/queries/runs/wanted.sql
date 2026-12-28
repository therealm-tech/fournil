SELECT run_id FROM runs
WHERE run_id = ANY($1) AND ended_at IS NULL AND cancel_asked_at IS NULL
