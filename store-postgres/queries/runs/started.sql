UPDATE runs SET started_at = clock_timestamp()
WHERE run_id = $1 AND ended_at IS NULL
