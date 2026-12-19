INSERT INTO
    member_invitations (id, workspace_id, digest, email, member_role, created_by, expires_at)
VALUES ($1, $2, $3, $4, $5, $6, $7)
RETURNING
    id,
    email,
    member_role,
    created_by,
    created_at,
    expires_at,
    used_at,
    used_by
