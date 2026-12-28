UPDATE runs
SET
    claimed_at = clock_timestamp(),
    encapsulated_key = NULL,
    ciphertext = NULL
WHERE run_id = $1
