DELETE FROM ticket_requests
WHERE filed_at < clock_timestamp() - INTERVAL '1 hour'
