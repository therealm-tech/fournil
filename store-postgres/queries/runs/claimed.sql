UPDATE runs
SET
    claimed_at = clock_timestamp(),
    renewed_at = clock_timestamp(),
    runner_id = $2,
    encapsulated_key = NULL,
    ciphertext = NULL
WHERE run_id = $1
