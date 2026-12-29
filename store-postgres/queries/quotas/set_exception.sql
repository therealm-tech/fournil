INSERT INTO quota_exceptions (user_id, concurrent_runs, run_minutes)
SELECT
    u.id AS user_id,
    $2::integer AS concurrent_runs,
    $3::integer AS run_minutes
FROM users AS u
WHERE u.id = $1
ON CONFLICT (user_id) DO UPDATE
    SET concurrent_runs = excluded.concurrent_runs, run_minutes = excluded.run_minutes
