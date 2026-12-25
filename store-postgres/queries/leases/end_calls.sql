WITH ended AS (
    DELETE FROM gateway_calls
    WHERE
        run_id = $1
        AND ($2::uuid IS NULL OR id = $2)
        AND (NOT $3 OR expires_at < now())
    RETURNING reserved_tokens, reserved_usd
),

freed AS (
    SELECT
        count(*)::integer AS calls,
        sum(reserved_tokens)::bigint AS tokens,
        coalesce(sum(reserved_usd), 0) AS usd
    FROM ended
    HAVING count(*) > 0
),

lease AS (
    UPDATE gateway_leases SET
        calls = gateway_leases.calls - freed.calls,
        used_tokens = least(
            gateway_leases.used_tokens + CASE WHEN $4 THEN freed.tokens ELSE 0 END,
            4611686018427387904
        ),
        used_usd = gateway_leases.used_usd + CASE WHEN $4 THEN freed.usd ELSE 0 END,
        reserved_tokens = gateway_leases.reserved_tokens - freed.tokens,
        reserved_usd = gateway_leases.reserved_usd - freed.usd
    FROM freed
    WHERE gateway_leases.run_id = $1
    RETURNING
        gateway_leases.run_id,
        gateway_leases.budget_id,
        gateway_leases.budget_day,
        freed.calls,
        freed.usd
),

shared AS (
    UPDATE gateway_days SET
        spent_usd = gateway_days.spent_usd + CASE WHEN $4 THEN lease.usd ELSE 0 END,
        reserved_usd = gateway_days.reserved_usd - lease.usd
    FROM lease
    WHERE
        gateway_days.budget_id = lease.budget_id
        AND gateway_days.budget_day = lease.budget_day
)

SELECT
    lease.calls,
    pg_notify('fournil_gateway_usage', lease.run_id)::text AS notified
FROM lease
