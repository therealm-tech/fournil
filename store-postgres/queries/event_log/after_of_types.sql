SELECT
    seq,
    cloudevent::text AS json_text
FROM event_log
WHERE seq > $1 AND cloudevent ->> 'type' = any($2)
ORDER BY seq
