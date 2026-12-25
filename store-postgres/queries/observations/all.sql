SELECT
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
    pull_request_auto_merge
FROM ticket_observations
