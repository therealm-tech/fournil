INSERT INTO revoked_sessions (session_id, expires_at)
VALUES ($1, $2)
ON CONFLICT (session_id) DO NOTHING
