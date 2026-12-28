UPDATE runs SET ended_at = clock_timestamp(), failure = $2
WHERE run_id = $1 AND ended_at IS NULL
