INSERT INTO invitations (id, digest, created_by, creator_epoch, expires_at)
SELECT
    $1 AS id,
    $2 AS digest,
    users.id AS created_by,
    users.session_epoch AS creator_epoch,
    $4 AS expires_at
FROM users
WHERE users.id = $3
RETURNING
    id,
    created_by,
    created_at,
    expires_at
