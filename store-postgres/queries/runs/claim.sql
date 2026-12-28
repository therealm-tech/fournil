SELECT
    run_id,
    workspace_id,
    forge,
    repository_path,
    issue,
    recipient,
    encapsulated_key,
    ciphertext
FROM runs
WHERE
    claimed_at IS NULL
    AND ended_at IS NULL
    AND recipient = $1
    AND workspace_id <> all($2)
ORDER BY filed_at, run_id
LIMIT 1
FOR UPDATE SKIP LOCKED
