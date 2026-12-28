UPDATE publisher_commands
SET
    finished_at = clock_timestamp(),
    report = $2,
    failure = $3
WHERE id = $1
