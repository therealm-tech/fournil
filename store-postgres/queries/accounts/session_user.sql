SELECT
    u.id,
    u.email,
    u.password_hash,
    u.instance_role,
    u.active,
    u.session_epoch,
    u.created_at
FROM users AS u
WHERE
    u.id = $1
    AND u.active
    AND u.session_epoch = $2
    AND NOT EXISTS (
        SELECT 1 FROM revoked_sessions AS r
        WHERE r.session_id = $3
    )
