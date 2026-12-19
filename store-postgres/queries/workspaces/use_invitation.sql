UPDATE member_invitations AS i
SET used_at = $2, used_by = $3
FROM workspace_members AS c
INNER JOIN users AS u ON c.user_id = u.id
WHERE
    i.digest = $1
    AND i.used_at IS NULL
    AND i.expires_at > $2
    AND c.workspace_id = i.workspace_id
    AND c.user_id = i.created_by
    AND u.active
    AND (
        c.member_role = 'owner'
        OR (c.member_role = 'admin' AND i.member_role IN ('member', 'viewer'))
    )
RETURNING
    i.workspace_id,
    i.member_role
