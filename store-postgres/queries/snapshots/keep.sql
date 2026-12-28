INSERT INTO repository_snapshots (forge, repository_path, taken_at, cause, observation)
SELECT
    $1 AS forge,
    $2 AS repository_path,
    $3 AS taken_at,
    $4 AS cause,
    $5 AS observation
WHERE
    EXISTS (
        SELECT 1
        FROM workspace_repositories
        WHERE forge = $1 AND repository_path = $2 AND detached_at IS NULL
    )
