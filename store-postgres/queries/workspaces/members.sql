SELECT
    u.id AS user_id,
    u.email,
    m.member_role,
    m.joined_at,
    u.password_hash IS NOT NULL AS has_password,
    array(
        SELECT i.provider
        FROM identities AS i
        WHERE i.user_id = u.id
        ORDER BY i.provider
    ) AS providers,
    count(*) OVER () AS total
FROM workspace_members AS m
INNER JOIN users AS u ON m.user_id = u.id
WHERE m.workspace_id = $1
ORDER BY m.joined_at, u.id
LIMIT $2 OFFSET $3
