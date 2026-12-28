SELECT
    run_id,
    workspace_id,
    forge,
    repository_path,
    issue,
    announcement,
    cause,
    started_at,
    failure,
    announced_at IS NOT NULL AS announced,
    cancel_asked_at IS NOT NULL AS cancelling,
    ended_at IS NOT NULL AS ended
FROM runs
ORDER BY filed_at, run_id
