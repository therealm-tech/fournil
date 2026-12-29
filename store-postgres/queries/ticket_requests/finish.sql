UPDATE ticket_requests
SET opening = $2
WHERE id = $1
