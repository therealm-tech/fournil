SELECT blocked_since
FROM stuck_alerts
WHERE forge = $1 AND repository_path = $2 AND issue = $3
