UPDATE password_resets
SET used_at = $2
FROM users AS holder, users AS creator
WHERE
    password_resets.digest = $1
    AND password_resets.used_at IS NULL
    AND password_resets.expires_at > $2
    AND holder.id = password_resets.user_id
    AND holder.instance_role IS DISTINCT FROM 'super_admin'
    AND creator.id = password_resets.created_by
    AND creator.active
    AND creator.instance_role IS NOT NULL
    AND creator.session_epoch = password_resets.creator_epoch
RETURNING password_resets.user_id
