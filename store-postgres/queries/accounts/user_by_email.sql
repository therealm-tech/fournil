SELECT
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at
FROM users
WHERE lower(email) = lower($1)
