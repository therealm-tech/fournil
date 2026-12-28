-- An hour late: a replica whose clock is behind still takes the cookie for a while.
DELETE FROM revoked_sessions
WHERE expires_at < now() - interval '1 hour'
