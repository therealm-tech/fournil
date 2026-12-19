UPDATE users
SET instance_role = $2
WHERE id = $1 AND instance_role IS DISTINCT FROM 'super_admin'
RETURNING
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at
