SELECT
    lease.run_id,
    lease.used_tokens,
    lease.used_usd::float8 AS used_usd,
    lease.closed_at IS NOT NULL AS closed,
    (lease.budget_usd IS NOT NULL AND (lease.used_usd >= lease.budget_usd) IS NOT FALSE)
    OR coalesce(shared.spent_usd >= shared.limit_usd, FALSE) AS spent
FROM gateway_leases AS lease
LEFT JOIN gateway_days AS shared
    ON lease.budget_id = shared.budget_id AND lease.budget_day = shared.budget_day
WHERE lease.run_id = any($1)
