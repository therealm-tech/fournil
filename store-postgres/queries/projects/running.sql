SELECT
    exists(
        SELECT 1
        FROM runs
        WHERE
            workspace_id = $1
            AND forge = $2
            AND repository_path = $3
            AND ended_at IS NULL
    ) AS running
