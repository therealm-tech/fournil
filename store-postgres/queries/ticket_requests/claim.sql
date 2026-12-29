UPDATE ticket_requests
SET started_at = clock_timestamp()
WHERE
    id = (
        SELECT waiting.id
        FROM ticket_requests AS waiting
        WHERE
            waiting.started_at IS NULL
            -- Nobody waits for an older one any more.
            AND waiting.filed_at > clock_timestamp() - make_interval(secs => $1)
            -- One at a time for a workspace, whose forge may hang: the others keep their turn.
            AND NOT EXISTS (
                SELECT 1 FROM ticket_requests AS under_way
                WHERE
                    under_way.workspace_id = waiting.workspace_id
                    AND under_way.started_at > clock_timestamp() - make_interval(secs => $2)
                    AND under_way.opening IS NULL
            )
        ORDER BY waiting.filed_at
        LIMIT 1
        FOR UPDATE SKIP LOCKED
    )
RETURNING id, workspace_id, draft
