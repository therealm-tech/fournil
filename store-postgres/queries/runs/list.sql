SELECT
    run_id,
    workspace_id,
    forge,
    repository_path,
    issue,
    filed_at,
    announcement,
    cause,
    started_at,
    failure,
    CASE WHEN cancel_asked_at IS NOT NULL THEN connection_lost END AS connection_lost,
    announced_at IS NOT NULL AS announced,
    ended_at IS NOT NULL AS ended
FROM runs
ORDER BY filed_at, run_id
