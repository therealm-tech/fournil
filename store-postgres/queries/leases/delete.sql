DELETE FROM gateway_leases
WHERE run_id = $1 AND closed_at IS NOT NULL AND calls = 0
