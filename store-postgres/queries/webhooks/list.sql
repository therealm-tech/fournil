SELECT
    id,
    display_name,
    chat_kind,
    failure,
    created_by,
    created_at,
    updated_at
FROM webhooks
WHERE workspace_id = $1
ORDER BY display_name, id
