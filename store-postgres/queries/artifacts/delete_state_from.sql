DELETE FROM run_state
WHERE run_id = $1 AND file_path = $2 AND start_at >= $3
