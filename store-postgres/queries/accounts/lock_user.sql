SELECT
    password_hash IS NOT NULL AS has_password,
    (
        SELECT count(*)
        FROM identities
        WHERE identities.user_id = users.id
    ) AS identities
FROM users
WHERE id = $1
FOR UPDATE
