UPDATE users
SET
    password_hash = $2,
    session_epoch = session_epoch + 1
WHERE id = $1 AND active
RETURNING
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at
