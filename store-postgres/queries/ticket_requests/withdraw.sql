DELETE FROM ticket_requests
WHERE id = $1 AND started_at IS NULL
