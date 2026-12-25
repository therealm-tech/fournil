SELECT DISTINCT run_id FROM gateway_calls
WHERE expires_at < now()
