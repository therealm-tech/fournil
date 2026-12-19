INSERT INTO api_tokens (id, user_id, title, digest, expires_at)
VALUES ($1, $2, $3, $4, $5)
RETURNING
    id,
    user_id,
    title,
    created_at,
    expires_at,
    last_used_at
