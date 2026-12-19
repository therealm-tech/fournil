INSERT INTO password_resets (id, digest, user_id, created_by, creator_epoch, expires_at)
SELECT
    $1 AS id,
    $2 AS digest,
    $3 AS user_id,
    creator.id AS created_by,
    creator.session_epoch AS creator_epoch,
    $5 AS expires_at
FROM users AS creator
WHERE creator.id = $4
RETURNING
    id,
    user_id,
    created_at,
    expires_at
