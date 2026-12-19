SELECT
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at,
    count(*) OVER () AS total
FROM users
ORDER BY created_at, id
LIMIT $1 OFFSET $2
