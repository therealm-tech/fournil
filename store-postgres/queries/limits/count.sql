INSERT INTO counted_attempts (attempt_id, count_key, expires_at)
SELECT
    $1 AS attempt_id,
    c.count_key,
    statement_timestamp() + make_interval(secs => $3) AS expires_at
FROM unnest($2::bytea[]) AS c (count_key)
