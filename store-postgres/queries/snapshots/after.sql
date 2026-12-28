SELECT
    s.forge,
    s.repository_path,
    s.taken_at,
    s.cause,
    s.observation
FROM repository_snapshots AS s
LEFT JOIN unnest($2::text[], $3::text[], $4::timestamptz[]) AS a (forge, repository_path, after)
    ON s.forge = a.forge AND s.repository_path = a.repository_path
WHERE s.taken_at > coalesce(a.after, $1)
ORDER BY s.taken_at, s.cause ->> 'correlation_id', s.forge, s.repository_path
