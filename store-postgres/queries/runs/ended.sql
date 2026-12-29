UPDATE runs SET ended_at = clock_timestamp(), failure = $3
WHERE run_id = $1 AND runner_id = $2 AND ended_at IS NULL
