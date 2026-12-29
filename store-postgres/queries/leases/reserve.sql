-- The silence is read once the lease is locked: read with the rest, it would let in a call whose
-- run fell silent while it waited for the row.
WITH free AS (
    SELECT run_id FROM gateway_leases
    WHERE
        run_id = $1
        AND closed_at IS NULL
        AND (budget_usd IS NULL OR used_usd + reserved_usd < budget_usd)
    FOR UPDATE
),

followed AS (
    SELECT free.run_id FROM free
    WHERE (
        SELECT run.silence FROM gateway_runs AS run
        WHERE run.run_id = free.run_id
    ) <= make_interval(secs => $4)
)

UPDATE gateway_leases SET
    reserved_tokens = gateway_leases.reserved_tokens + $2,
    reserved_usd = gateway_leases.reserved_usd + $3::numeric
FROM followed
WHERE gateway_leases.run_id = followed.run_id
RETURNING gateway_leases.budget_id, gateway_leases.budget_day::text AS budget_day
