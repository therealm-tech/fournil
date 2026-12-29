UPDATE runs SET started_at = clock_timestamp()
WHERE run_id = $1 AND runner_id = $2 AND ended_at IS NULL
