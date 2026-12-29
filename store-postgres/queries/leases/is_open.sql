SELECT count(*) > 0 AS is_open
FROM gateway_leases AS lease
INNER JOIN gateway_runs AS run ON lease.run_id = run.run_id
WHERE
    (lease.token_digest = $1 OR lease.run_id = $2)
    AND lease.closed_at IS NULL
    AND run.silence <= make_interval(secs => $3)
