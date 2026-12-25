SELECT DISTINCT file_path FROM run_state
WHERE run_id = $1
ORDER BY file_path
