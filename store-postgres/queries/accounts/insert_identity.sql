INSERT INTO identities (id, user_id, provider, subject, handle)
VALUES ($1, $2, $3, $4, $5)
RETURNING
    id,
    user_id,
    provider,
    subject,
    handle,
    created_at
