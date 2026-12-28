SELECT chat_kind
FROM webhooks
WHERE workspace_id = $1 AND id = $2
FOR UPDATE
