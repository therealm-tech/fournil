UPDATE password_resets
SET used_at = $2
WHERE digest = $1 AND used_at IS NULL AND expires_at > $2
RETURNING user_id
