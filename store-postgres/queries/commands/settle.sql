DELETE FROM publisher_commands
WHERE id IN (
    SELECT id FROM publisher_commands
    WHERE
        forge = $1
        AND repository_path = $2
        AND issue = $3
        AND command_key <> ALL($4)
    FOR UPDATE SKIP LOCKED
)
