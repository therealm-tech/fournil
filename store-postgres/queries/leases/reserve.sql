UPDATE gateway_leases SET
    reserved_tokens = reserved_tokens + $2,
    reserved_usd = reserved_usd + $3::numeric
WHERE
    run_id = $1
    AND closed_at IS NULL
    AND run_id IN (
        SELECT gateway_runs.run_id FROM gateway_runs
        WHERE gateway_runs.silence <= make_interval(secs => $4)
    )
    AND (budget_usd IS NULL OR used_usd + reserved_usd < budget_usd)
RETURNING budget_id, budget_day::text AS budget_day
