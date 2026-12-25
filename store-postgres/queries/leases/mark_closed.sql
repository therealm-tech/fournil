UPDATE gateway_leases SET closed_at = coalesce(closed_at, now())
WHERE run_id = $1
