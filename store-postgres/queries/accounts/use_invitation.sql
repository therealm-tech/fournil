UPDATE invitations
SET used_at = $2
FROM users AS creator
WHERE
    invitations.digest = $1
    AND invitations.used_at IS NULL
    AND invitations.expires_at > $2
    AND creator.id = invitations.created_by
    AND creator.active
    AND creator.instance_role IS NOT NULL
    AND creator.session_epoch = invitations.creator_epoch
RETURNING invitations.id
