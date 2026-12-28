-- From the part that holds the byte $3 on, the parts that follow it.
SELECT
    parts.start_at,
    parts.part_bytes
FROM run_state AS parts
WHERE
    parts.run_id = $1
    AND parts.file_path = $2
    AND parts.start_at >= (
        SELECT max(earlier.start_at) FROM run_state AS earlier
        WHERE earlier.run_id = $1 AND earlier.file_path = $2 AND earlier.start_at <= $3
    )
ORDER BY parts.start_at
LIMIT $4
