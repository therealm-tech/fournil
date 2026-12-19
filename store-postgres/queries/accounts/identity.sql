SELECT
    id,
    user_id,
    provider,
    subject,
    handle,
    created_at
FROM identities
WHERE provider = $1 AND subject = $2
