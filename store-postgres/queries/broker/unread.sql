WITH ranked AS (
    SELECT
        m.seq,
        m.id,
        m.posted_at,
        m.forge,
        m.repository_path,
        m.issue,
        m.message,
        row_number() OVER (PARTITION BY p.project_id ORDER BY m.seq DESC) AS place
    FROM broker_messages AS m
    INNER JOIN unnest($2::text[]) AS p (project_id) ON m.project_ids ? p.project_id
    WHERE
        m.workspace_id = $1::text
        AND (m.forge, m.repository_path, m.issue) <> ($3, $4, $5::text)
)

SELECT DISTINCT
    w.seq,
    w.id,
    w.posted_at,
    w.forge,
    w.repository_path,
    w.issue,
    w.message
FROM ranked AS w
WHERE
    w.place <= $6
    AND NOT EXISTS (
        SELECT 1 FROM broker_readings AS r
        WHERE
            r.forge = $3
            AND r.repository_path = $4
            AND r.issue::text = $5::text
            AND r.message_ids ? w.id::text
    )
ORDER BY w.seq
