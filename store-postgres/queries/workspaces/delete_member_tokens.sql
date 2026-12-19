DELETE FROM api_tokens
WHERE workspace_id = $1 AND user_id = $2
