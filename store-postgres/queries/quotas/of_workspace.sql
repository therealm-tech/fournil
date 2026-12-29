SELECT
    e.concurrent_runs,
    coalesce(w.created_by, w.id) AS holder
FROM workspaces AS w
LEFT JOIN quota_exceptions AS e ON w.created_by = e.user_id
WHERE w.id = $1
