SELECT
    w.id,
    w.slug,
    w.display_name,
    w.created_by,
    w.created_at,
    m.member_role
FROM workspace_members AS m
INNER JOIN workspaces AS w ON m.workspace_id = w.id
WHERE m.user_id = $1
ORDER BY lower(w.display_name), w.slug
