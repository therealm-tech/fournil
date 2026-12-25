SELECT run_id FROM gateway_leases
WHERE run_id <> all($1)
