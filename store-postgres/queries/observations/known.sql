SELECT
    o.forge,
    o.repository_path,
    o.issue,
    o.title,
    o.observed_at,
    o.ticket_state,
    o.ready_by,
    o.ready_at,
    o.depends_on,
    o.profile_names,
    o.labels,
    o.issue_status,
    o.pull_request,
    o.pull_request_url,
    o.pull_request_state,
    o.pull_request_ci,
    o.pull_request_auto_merge
FROM ticket_observations AS o
INNER JOIN workspace_repositories AS r
    ON
        o.forge = r.forge
        AND o.repository_path = r.repository_path
        AND r.repository_usage = 'managed'
        AND r.detached_at IS NULL
        AND o.observed_at >= r.attached_at
WHERE
    o.ticket_state IS NOT NULL
    OR o.issue_status IS NULL
    OR o.issue_status = 'open'
    OR o.pull_request_state = 'open'
    OR EXISTS (
        SELECT 1
        FROM unnest($1::text[], $2::text[], $3::bigint[]) AS t (forge, repository_path, issue)
        WHERE
            t.forge = o.forge
            AND t.repository_path = o.repository_path
            AND t.issue = o.issue
    )
