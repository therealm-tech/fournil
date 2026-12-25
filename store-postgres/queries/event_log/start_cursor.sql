INSERT INTO event_cursors (consumer, seq)
SELECT
    $1 AS consumer,
    coalesce(max(seq), 0) AS seq
FROM event_log
ON CONFLICT (consumer) DO NOTHING
