INSERT INTO api_tokens (id, user_id, title, digest, expires_at, workspace_id, creates_tickets)
SELECT
    $1 AS id,
    $2 AS user_id,
    $3 AS title,
    $4 AS digest,
    $5 AS expires_at,
    $6 AS workspace_id,
    $7 AS creates_tickets
WHERE
    EXISTS (
        SELECT 1 FROM workspace_members
        WHERE workspace_id = $6 AND user_id = $2
    )
RETURNING
    id,
    user_id,
    workspace_id,
    creates_tickets,
    title,
    created_at,
    expires_at,
    last_used_at
