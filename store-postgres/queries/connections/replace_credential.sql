UPDATE forge_connections
SET
    recipient = $3,
    encapsulated_key = $4,
    ciphertext = $5,
    account_name = $6,
    scopes = $7,
    expires_at = $8,
    checked_at = $9,
    unusable_reason = NULL,
    warned_days = NULL,
    listed_at = NULL,
    list_due_at = now(),
    updated_at = now()
WHERE workspace_id = $1 AND id = $2
