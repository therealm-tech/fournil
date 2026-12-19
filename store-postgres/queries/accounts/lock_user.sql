SELECT password_hash IS NOT NULL AS has_password
FROM users
WHERE id = $1
FOR UPDATE
