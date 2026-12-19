SELECT
    id,
    created_by,
    created_at,
    expires_at,
    count(*) OVER () AS total
FROM invitations
WHERE used_at IS NULL AND expires_at > $1
ORDER BY created_at DESC, id DESC
LIMIT $2 OFFSET $3
