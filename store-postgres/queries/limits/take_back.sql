DELETE FROM counted_attempts
WHERE attempt_id = $1 OR count_key = $2
