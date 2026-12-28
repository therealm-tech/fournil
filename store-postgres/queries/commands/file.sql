INSERT INTO
    publisher_commands (
        forge, repository_path, issue, command_key, workspace_id, command, cause, urgent
    )
SELECT
    filed.forge,
    filed.repository_path,
    filed.issue,
    filed.command_key,
    filed.workspace_id,
    filed.command,
    filed.cause,
    filed.urgent
FROM (
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
)
    AS filed (
        forge, repository_path, issue, command_key, workspace_id, command, cause, urgent
    )
-- An auto-merge turned on again would make the report of the earlier turn-off a lie.
WHERE
    filed.command ->> 'do' <> 'enable_auto_merge' OR NOT EXISTS (
        SELECT 1 FROM publisher_commands AS earlier
        WHERE
            earlier.forge = filed.forge
            AND earlier.repository_path = filed.repository_path
            AND earlier.issue = filed.issue
            AND earlier.command ->> 'do' = 'disable_auto_merge'
    )
ON CONFLICT (forge, repository_path, issue, command_key) DO NOTHING
