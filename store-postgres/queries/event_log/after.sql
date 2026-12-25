SELECT
    seq,
    cloudevent::text AS json_text
FROM event_log
WHERE seq > $1
ORDER BY seq
LIMIT $2
