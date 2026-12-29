SELECT
    id,
    user_id,
    workspace_id,
    creates_tickets,
    title,
    created_at,
    expires_at,
    last_used_at,
    count(*) OVER () AS total
FROM api_tokens
WHERE user_id = $1 AND expires_at > $2
ORDER BY created_at DESC, id DESC
LIMIT $3 OFFSET $4
