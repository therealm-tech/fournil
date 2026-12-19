UPDATE users
SET
    instance_role = 'super_admin',
    active = TRUE,
    password_hash = coalesce($2, password_hash),
    session_epoch = session_epoch + CASE WHEN $2 IS NULL THEN 0 ELSE 1 END
WHERE lower(email COLLATE "C") = lower($1 COLLATE "C")
RETURNING
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at
