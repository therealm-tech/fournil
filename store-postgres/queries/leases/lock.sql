SELECT run_id FROM gateway_leases
WHERE run_id = $1
FOR UPDATE
