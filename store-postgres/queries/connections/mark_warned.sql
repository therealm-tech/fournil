UPDATE forge_connections
SET warned_days = $3
WHERE id = $1 AND expires_at = $2
