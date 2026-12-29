-- The silence is read once the lease is locked: read with the rest, it would let in a call whose
-- run fell silent while it waited for the row.
WITH free AS (
    SELECT run_id FROM gateway_leases
    WHERE token_digest = $1 AND closed_at IS NULL AND calls < $5
    FOR UPDATE
),

followed AS (
    SELECT free.run_id FROM free
    WHERE (
        SELECT run.silence FROM gateway_runs AS run
        WHERE run.run_id = free.run_id
    ) <= make_interval(secs => $6)
),

lease AS (
    UPDATE gateway_leases SET calls = gateway_leases.calls + 1
    FROM followed
    WHERE gateway_leases.run_id = followed.run_id
    RETURNING gateway_leases.*
),

begun AS (
    INSERT INTO gateway_calls (id, run_id, replica_id, used_usd, reserved_usd, expires_at)
    SELECT
        $2 AS id,
        lease.run_id,
        $3 AS replica_id,
        CASE WHEN lease.used_usd IS NOT NULL THEN 0 END AS used_usd,
        CASE WHEN lease.used_usd IS NOT NULL THEN 0 END AS reserved_usd,
        now() + make_interval(secs => $4) AS expires_at
    FROM lease
)

SELECT
    lease.run_id,
    lease.provider_kind,
    lease.base_url,
    lease.model_name,
    lease.prices::text AS prices,
    lease.recipient,
    lease.encapsulated_key,
    lease.ciphertext,
    (lease.budget_usd IS NOT NULL AND (lease.used_usd >= lease.budget_usd) IS NOT FALSE)
    OR coalesce(shared.spent_usd >= shared.limit_usd, FALSE) AS spent
FROM lease
LEFT JOIN gateway_days AS shared
    ON lease.budget_id = shared.budget_id AND lease.budget_day = shared.budget_day
