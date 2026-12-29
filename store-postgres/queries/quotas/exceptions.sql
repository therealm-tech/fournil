SELECT
    user_id,
    concurrent_runs,
    run_minutes,
    count(*) OVER () AS total
FROM quota_exceptions
ORDER BY user_id
LIMIT $1 OFFSET $2
