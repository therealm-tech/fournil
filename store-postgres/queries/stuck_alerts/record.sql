INSERT INTO stuck_alerts (forge, repository_path, issue, blocked_since)
VALUES ($1, $2, $3, $4)
ON CONFLICT (forge, repository_path, issue)
DO UPDATE SET blocked_since = excluded.blocked_since
