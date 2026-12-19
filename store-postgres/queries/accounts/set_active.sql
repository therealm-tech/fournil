UPDATE users
SET
    active = $2,
    session_epoch = session_epoch + CASE WHEN active AND NOT $2 THEN 1 ELSE 0 END
WHERE id = $1 AND instance_role IS DISTINCT FROM 'super_admin'
RETURNING
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at
