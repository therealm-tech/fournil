DELETE FROM ticket_observations
WHERE forge = $1 AND repository_path = $2 AND issue = $3
