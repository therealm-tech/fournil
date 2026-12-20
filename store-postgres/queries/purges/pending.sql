SELECT
    id,
    workspace_id,
    forge,
    repository_path,
    attached_at,
    coalesce(detached_at, requested_at) AS detached_at
FROM repository_purges
WHERE done_at IS NULL
ORDER BY requested_at, id
