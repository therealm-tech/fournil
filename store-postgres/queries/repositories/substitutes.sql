-- For each attached repository, the connection of its workspace that would take over from its own:
-- one that serves and reaches it on the same forge, as its administrator when the workspace manages
-- it. A GitHub App goes first, then the oldest.
SELECT DISTINCT ON (r.id)
    r.id AS repository_id,
    r.repository_path,
    r.workspace_id,
    w.slug AS workspace_slug,
    f.web_url AS forge_url,
    f.id AS from_id,
    f.display_name AS from_name,
    c.id AS to_id,
    c.display_name AS to_name
FROM workspace_repositories AS r
INNER JOIN workspaces AS w ON r.workspace_id = w.id
INNER JOIN forge_connections AS f
    ON r.connection_id = f.id AND r.workspace_id = f.workspace_id
INNER JOIN forge_connections AS c
    ON r.workspace_id = c.workspace_id AND f.web_url = c.web_url AND f.id <> c.id
INNER JOIN connection_repositories AS l
    ON c.id = l.connection_id AND r.repository_path = l.repository_path
WHERE
    r.detached_at IS NULL
    AND ($1::uuid IS NULL OR r.workspace_id = $1)
    AND ($4 OR f.unusable_reason IS NOT NULL)
    AND c.unusable_reason IS NULL
    AND (c.expires_at IS NULL OR c.expires_at > $2)
    AND c.listed_at >= $3
    AND (l.administered OR r.repository_usage = 'context')
ORDER BY r.id ASC, (c.connection_kind = 'github_app') DESC, c.created_at ASC, c.id ASC
