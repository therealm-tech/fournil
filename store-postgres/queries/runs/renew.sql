UPDATE runs SET renewed_at = clock_timestamp()
WHERE run_id = any($1) AND runner_id = $2 AND ended_at IS NULL
RETURNING run_id, cancel_asked_at IS NULL AS wanted
