UPDATE forge_connections
SET
    account_name = $2,
    scopes = $3,
    warned_days = CASE
        WHEN expires_at IS NOT DISTINCT FROM $4 THEN warned_days
    END,
    expires_at = $4,
    checked_at = $5,
    unusable_reason = NULL
WHERE id = $1 AND ciphertext = $6
