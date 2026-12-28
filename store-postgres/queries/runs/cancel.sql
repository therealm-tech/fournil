-- One no runner has claimed ends here. A claim under way holds the row until it is committed.
UPDATE runs
SET
    cancel_asked_at = clock_timestamp(),
    connection_lost = $2,
    ended_at = CASE WHEN claimed_at IS NULL THEN clock_timestamp() END,
    failure = CASE WHEN claimed_at IS NULL THEN 'cancelled before it started' END,
    encapsulated_key = NULL,
    ciphertext = NULL
WHERE run_id = $1 AND ended_at IS NULL AND cancel_asked_at IS NULL
