-- The runs a runner follows, and how long ago it last showed it: the gateway lets in the calls of
-- these alone, and its role reads nothing else of the runs. A distance, whichever way: one shown in
-- the future was before the clock was set back. `security_barrier` keeps a query from reading the
-- rows it leaves out through the errors of its own conditions.
CREATE VIEW gateway_runs WITH (security_barrier) AS
SELECT
    r.run_id,
    greatest(
        clock_timestamp() - r.renewed_at, r.renewed_at - clock_timestamp()
    ) AS silence
FROM runs AS r
WHERE r.claimed_at IS NOT NULL AND r.ended_at IS NULL;
