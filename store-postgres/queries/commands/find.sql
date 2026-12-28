SELECT
    report,
    failure
FROM publisher_commands
WHERE
    forge = $1
    AND repository_path = $2
    AND issue = $3
    AND command_key = $4
    AND workspace_id = $5
