INSERT INTO
    ticket_observations (
        forge,
        repository_path,
        issue,
        title,
        observed_at,
        ticket_state,
        ready_by,
        ready_at,
        depends_on,
        profile_names,
        issue_status,
        pull_request,
        pull_request_url,
        pull_request_state,
        pull_request_ci,
        pull_request_auto_merge,
        labels
    )
SELECT
    $1 AS forge,
    $2 AS repository_path,
    $3 AS issue,
    $4 AS title,
    $5 AS observed_at,
    $6 AS ticket_state,
    $7 AS ready_by,
    $8 AS ready_at,
    $9 AS depends_on,
    $10 AS profile_names,
    $11 AS issue_status,
    $12 AS pull_request,
    $13 AS pull_request_url,
    $14 AS pull_request_state,
    $15 AS pull_request_ci,
    $16 AS pull_request_auto_merge,
    $17 AS labels
WHERE
    EXISTS (
        SELECT 1
        FROM workspace_repositories
        WHERE
            forge = $1
            AND repository_path = $2
            AND repository_usage = 'managed'
            AND detached_at IS NULL
    )
ON CONFLICT (forge, repository_path, issue) DO UPDATE
    SET
        title = excluded.title,
        observed_at = excluded.observed_at,
        ticket_state = excluded.ticket_state,
        ready_by = excluded.ready_by,
        ready_at = excluded.ready_at,
        depends_on = excluded.depends_on,
        profile_names = excluded.profile_names,
        issue_status = excluded.issue_status,
        pull_request = excluded.pull_request,
        pull_request_url = excluded.pull_request_url,
        pull_request_state = excluded.pull_request_state,
        pull_request_ci = excluded.pull_request_ci,
        pull_request_auto_merge = excluded.pull_request_auto_merge,
        labels = excluded.labels
