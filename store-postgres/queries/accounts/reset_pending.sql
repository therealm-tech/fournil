SELECT EXISTS(
    SELECT 1
    FROM password_resets
    INNER JOIN users AS holder ON password_resets.user_id = holder.id
    INNER JOIN users AS creator ON password_resets.created_by = creator.id
    WHERE
        password_resets.digest = $1
        AND password_resets.used_at IS NULL
        AND password_resets.expires_at > $2
        AND holder.active
        AND holder.instance_role IS DISTINCT FROM 'super_admin'
        AND creator.active
        AND creator.instance_role IS NOT NULL
        AND creator.session_epoch = password_resets.creator_epoch
)
