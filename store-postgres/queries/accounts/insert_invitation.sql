INSERT INTO invitations (id, digest, created_by, expires_at)
VALUES ($1, $2, $3, $4)
RETURNING
    id,
    created_by,
    created_at,
    expires_at
