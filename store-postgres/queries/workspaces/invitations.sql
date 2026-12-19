SELECT
    id,
    email,
    member_role,
    created_by,
    created_at,
    expires_at,
    used_at,
    used_by,
    count(*) OVER () AS total
FROM member_invitations
WHERE workspace_id = $1 AND expires_at > $2
ORDER BY created_at DESC, id DESC
LIMIT $3 OFFSET $4
