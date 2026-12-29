SELECT
    api_tokens.id AS token_id,
    api_tokens.expires_at AS token_expires_at,
    api_tokens.workspace_id AS token_workspace_id,
    api_tokens.creates_tickets AS token_creates_tickets,
    users.id,
    users.email,
    users.password_hash,
    users.instance_role,
    users.active,
    users.session_epoch,
    users.created_at
FROM api_tokens
INNER JOIN users ON api_tokens.user_id = users.id
WHERE api_tokens.digest = $1 AND api_tokens.expires_at > $2 AND users.active
