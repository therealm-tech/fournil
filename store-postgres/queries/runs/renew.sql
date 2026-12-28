-- Past a row the broker holds, which would keep the other runs from being renewed.
WITH free AS (
    SELECT run_id FROM runs
    WHERE run_id = any($1) AND runner_id = $2 AND ended_at IS NULL
    FOR NO KEY UPDATE SKIP LOCKED
),

renewed AS (
    UPDATE runs AS r SET renewed_at = clock_timestamp()
    FROM free AS f
    WHERE r.run_id = f.run_id
    RETURNING r.run_id
)

SELECT
    r.run_id,
    r.cancel_asked_at IS NULL AS wanted,
    n.run_id IS NOT NULL AS renewed
FROM runs AS r
LEFT JOIN renewed AS n ON r.run_id = n.run_id
WHERE r.run_id = any($1) AND r.runner_id = $2 AND r.ended_at IS NULL
