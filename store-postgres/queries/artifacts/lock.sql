SELECT run_id FROM run_manifests
WHERE run_id = $1
FOR UPDATE
