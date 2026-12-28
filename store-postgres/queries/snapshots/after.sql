SELECT
    forge,
    repository_path,
    taken_at,
    cause,
    observation
FROM repository_snapshots
WHERE taken_at > $1
ORDER BY taken_at, cause ->> 'correlation_id', forge, repository_path
