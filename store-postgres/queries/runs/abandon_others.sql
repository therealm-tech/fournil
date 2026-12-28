UPDATE runs
SET
    ended_at = clock_timestamp(),
    failure = CASE WHEN started_at IS NULL THEN 'fournil stopped before it started' END,
    encapsulated_key = NULL,
    ciphertext = NULL
WHERE ended_at IS NULL AND recipient <> $1
