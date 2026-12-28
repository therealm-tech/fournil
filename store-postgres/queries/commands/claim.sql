SELECT
    id,
    workspace_id,
    forge,
    repository_path,
    issue,
    command,
    cause,
    urgent
FROM publisher_commands AS claimed
WHERE
    finished_at IS NULL
    -- Only these use the clone of the repository: the others, turning auto-merge off among them,
    -- do not wait for it.
    AND NOT (
        command ->> 'do' IN ('publish', 'update', 'changes', 'review')
        AND EXISTS (
            SELECT 1 FROM unnest($1::text[], $2::text[]) AS busy (forge, repository_path)
            WHERE
                busy.forge = claimed.forge
                AND busy.repository_path = claimed.repository_path
        )
    )
    AND NOT EXISTS (
        SELECT 1 FROM publisher_commands AS earlier
        WHERE
            earlier.forge = claimed.forge
            AND earlier.repository_path = claimed.repository_path
            AND earlier.issue = claimed.issue
            AND earlier.finished_at IS NULL
            AND earlier.id < claimed.id
    )
ORDER BY id
LIMIT 1
FOR UPDATE SKIP LOCKED
