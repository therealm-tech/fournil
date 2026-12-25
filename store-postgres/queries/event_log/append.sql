INSERT INTO event_log (cloudevent) VALUES ($1)
ON CONFLICT (id) DO NOTHING
