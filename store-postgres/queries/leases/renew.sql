WITH mine AS (
    SELECT id FROM gateway_calls
    WHERE replica_id = $1 AND id = any($2)
    FOR UPDATE SKIP LOCKED
)

UPDATE gateway_calls SET expires_at = now() + make_interval(secs => $3)
FROM mine
WHERE gateway_calls.id = mine.id
