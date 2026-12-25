WITH charged AS (
    UPDATE gateway_calls AS current_call SET
        used_tokens = greatest(earlier.used_tokens, $2),
        used_usd = greatest(earlier.used_usd, $3::numeric),
        reserved_tokens = greatest(
            earlier.reserved_tokens - greatest($2 - earlier.used_tokens, 0), 0
        ),
        reserved_usd = earlier.reserved_usd - least(
            earlier.reserved_usd, greatest($3::numeric - earlier.used_usd, 0)
        )
    FROM gateway_calls AS earlier
    WHERE earlier.id = current_call.id AND current_call.id = $1
    RETURNING
        current_call.run_id,
        current_call.used_tokens - earlier.used_tokens AS tokens,
        current_call.used_usd - earlier.used_usd AS usd,
        earlier.reserved_tokens - current_call.reserved_tokens AS freed_tokens,
        earlier.reserved_usd - current_call.reserved_usd AS freed_usd
),

lease AS (
    UPDATE gateway_leases SET
        used_tokens = least(gateway_leases.used_tokens + charged.tokens, 4611686018427387904),
        used_usd = gateway_leases.used_usd + charged.usd,
        reserved_tokens = gateway_leases.reserved_tokens - charged.freed_tokens,
        reserved_usd = gateway_leases.reserved_usd - charged.freed_usd
    FROM charged
    WHERE gateway_leases.run_id = charged.run_id
    RETURNING
        gateway_leases.run_id,
        gateway_leases.budget_id,
        gateway_leases.budget_day,
        charged.usd,
        charged.freed_usd
),

shared AS (
    UPDATE gateway_days SET
        spent_usd = gateway_days.spent_usd + lease.usd,
        reserved_usd = gateway_days.reserved_usd - lease.freed_usd
    FROM lease
    WHERE
        gateway_days.budget_id = lease.budget_id
        AND gateway_days.budget_day = lease.budget_day
)

SELECT pg_notify('fournil_gateway_usage', lease.run_id)::text FROM lease
