INSERT INTO users (id, email, password_hash, instance_role)
VALUES ($1, $2, $3, $4)
RETURNING
    id,
    email,
    password_hash,
    instance_role,
    active,
    session_epoch,
    created_at
