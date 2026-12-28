SELECT
    p.id,
    p.display_name,
    p.is_default,
    r.forge,
    r.repository_path,
    r.detached_at IS NULL AS attached
FROM projects AS p
LEFT JOIN project_repositories AS m ON p.id = m.project_id
-- What a repository was in during a past stay counts only while the workspace holds it no more.
LEFT JOIN workspace_repositories AS r
    ON
        m.stay_id = r.id
        AND (
            r.detached_at IS NULL
            OR NOT EXISTS (
                SELECT 1
                FROM workspace_repositories AS held
                WHERE
                    held.workspace_id = r.workspace_id
                    AND held.forge = r.forge
                    AND held.repository_path = r.repository_path
                    AND held.detached_at IS NULL
            )
        )
WHERE p.workspace_id = $1
ORDER BY p.is_default DESC, lower(p.display_name) ASC, r.forge ASC, r.repository_path ASC
