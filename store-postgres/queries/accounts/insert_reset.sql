INSERT INTO password_resets (id, digest, user_id, created_by, expires_at)
VALUES ($1, $2, $3, $4, $5)
RETURNING
    id,
    user_id,
    created_at,
    expires_at
