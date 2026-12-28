SELECT
    r.repository_path,
    r.administered
FROM connection_repositories AS r
INNER JOIN forge_connections AS c ON r.connection_id = c.id
WHERE
    r.connection_id = $1
    AND r.repository_path = ANY($2)
    AND c.unusable_reason IS NULL
    AND c.listed_at >= $3
