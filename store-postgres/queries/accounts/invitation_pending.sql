SELECT EXISTS(
    SELECT 1
    FROM invitations
    INNER JOIN users AS creator ON invitations.created_by = creator.id
    WHERE
        invitations.digest = $1
        AND invitations.used_at IS NULL
        AND invitations.expires_at > $2
        AND creator.active
        AND creator.instance_role IS NOT NULL
        AND creator.session_epoch = invitations.creator_epoch
)
