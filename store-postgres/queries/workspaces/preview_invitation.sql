SELECT
    w.display_name,
    i.member_role
FROM member_invitations AS i
INNER JOIN workspaces AS w ON i.workspace_id = w.id
INNER JOIN workspace_members AS c
    ON i.workspace_id = c.workspace_id AND i.created_by = c.user_id
INNER JOIN users AS u ON c.user_id = u.id
WHERE
    i.digest = $1
    AND i.used_at IS NULL
    AND i.expires_at > $2
    AND u.active
    AND (
        c.member_role = 'owner'
        OR (c.member_role = 'admin' AND i.member_role IN ('member', 'viewer'))
    )
