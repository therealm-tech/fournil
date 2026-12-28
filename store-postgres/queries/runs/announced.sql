UPDATE runs SET announced_at = clock_timestamp()
WHERE run_id = $1
