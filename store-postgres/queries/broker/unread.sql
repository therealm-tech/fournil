SELECT DISTINCT
    w.seq,
    w.event_id,
    w.posted_at,
    w.forge,
    w.repository_path,
    w.issue,
    w.message
FROM unnest($2::text[]) AS p (project_id)
CROSS JOIN
    LATERAL ( -- noqa: ST05
        SELECT
            m.seq,
            m.event_id,
            m.posted_at,
            m.forge,
            m.repository_path,
            m.issue,
            m.message
        FROM broker_messages AS m
        WHERE
            m.workspace_id = $1::text
            AND m.project_id = p.project_id
            AND (m.forge, m.repository_path, m.issue) <> ($3, $4, $5::text)
        ORDER BY m.seq DESC
        LIMIT $6
    ) AS w
WHERE
    NOT EXISTS (
        SELECT 1 FROM broker_readings AS r
        WHERE
            r.forge = $3
            AND r.repository_path = $4
            AND r.issue::text = $5::text
            AND r.message_ids ? w.event_id::text
    )
ORDER BY w.seq
