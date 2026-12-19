INSERT INTO identities (id, user_id, provider, subject, handle)
SELECT
    $1 AS id,
    users.id AS user_id,
    $3 AS provider,
    $4 AS subject,
    $5 AS handle
FROM users
WHERE users.id = $2 AND users.active AND users.session_epoch = $6
FOR SHARE
RETURNING
    id,
    user_id,
    provider,
    subject,
    handle,
    created_at
