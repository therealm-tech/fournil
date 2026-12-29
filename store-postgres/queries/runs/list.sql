SELECT
    run_id,
    workspace_id,
    quota_holder,
    forge,
    repository_path,
    issue,
    filed_at,
    announcement,
    cause,
    started_at,
    failure,
    CASE
        WHEN cancel_asked_at IS NULL THEN NULL
        WHEN timed_out THEN 'timed_out'
        WHEN connection_lost THEN 'connection_lost'
        ELSE 'cancelled'
    END AS stopping,
    announced_at IS NOT NULL AS announced,
    ended_at IS NOT NULL AS ended
FROM runs
ORDER BY filed_at, run_id
